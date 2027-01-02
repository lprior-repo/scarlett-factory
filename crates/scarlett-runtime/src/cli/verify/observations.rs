use super::{Holdout, Result};
use crate::run_start::checkout::exchange::VerificationRequest;
use scarlett_types::EvidenceLevel;
use serde::Serialize;
use sqlx::PgPool;
use std::collections::BTreeMap;

pub(super) struct Recorder<'a> {
    pub pool: &'a PgPool,
    pub org: &'a str,
    pub project: &'a str,
    pub request: &'a VerificationRequest,
}

#[derive(Serialize)]
struct Reading<'a> {
    sensor: String,
    clause: Option<&'a str>,
    passed: bool,
    level: Option<EvidenceLevel>,
}

fn visible<'a>(stdout: &'a str, contract: bool) -> Result<Vec<Reading<'a>>> {
    let mut results = BTreeMap::new();
    for line in stdout.lines().take(32768) {
        let Some((name, state)) = line.trim().strip_prefix("test ").and_then(|s| s.rsplit_once(" ... ")) else { continue };
        let passed = match state { "ok" => true, "FAILED" => false, _ => continue };
        let name = name.strip_suffix(" - should panic").map_or(name, |s| s);
        if name.is_empty() || name.len() > 440 || name.chars().any(char::is_control) { continue; }
        if results.len() >= 2048 { return Err("too many test observations".into()); }
        results.entry(name).and_modify(|v: &mut bool| *v &= passed).or_insert(passed);
    }
    Ok(results.into_iter().map(|(name, passed)| {
        let prefix = if contract { "contract" } else { "test" };
        let linked = name.rsplit("::").next().and_then(|s| s.strip_prefix("spec_"))
            .and_then(|s| s.split_once('_')).filter(|(n, _)| n.len() == 3 && n.bytes().all(|c| c.is_ascii_digit()));
        let level = if contract && linked.is_some_and(|(_, kind)| kind.starts_with("property_")) {
            EvidenceLevel::PropertyTested
        } else { EvidenceLevel::Tested };
        Reading { sensor: format!("{prefix}:{name}"), clause: contract.then_some(linked).flatten().map(|(n, _)| n),
            passed, level: passed.then_some(level) }
    }).collect())
}

impl Recorder<'_> {
    pub async fn expected_clauses(&self) -> Result<()> {
        let request = self.request;
        let numbers: Vec<i32> = sqlx::query_scalar("SELECT (item->>'number')::integer
            FROM factory_pending_starts p JOIN factory_run_bindings b
              ON b.org_id=p.org_id AND b.factory_project_id=p.factory_project_id AND b.id::text=p.binding_id
            CROSS JOIN LATERAL jsonb_array_elements(b.locked_contract#>'{draft,contract,clauses}') item
            WHERE p.org_id=$1 AND p.factory_project_id=$2 AND p.id::text=$3 AND p.claim_generation=$4
              AND p.lease_owner=$5 AND p.status='leased' AND p.lease_expires_at>clock_timestamp()
            ORDER BY 1 LIMIT 256")
            .bind(self.org).bind(self.project).bind(&request.task_id).bind(i64::try_from(request.generation)?)
            .bind(&request.worker_id).fetch_all(self.pool).await?;
        if numbers.is_empty() { return Ok(()); }
        let clauses: Vec<_> = numbers.into_iter().map(|number| format!("{number:03}")).collect();
        let readings: Vec<_> = clauses.iter().map(|clause| Reading {
            sensor: format!("expected:{clause}"), clause: Some(clause), passed: true, level: None,
        }).collect();
        self.record(&readings).await
    }

    pub async fn tests(&self, stdout: &str, contract: bool) -> Result<()> {
        let readings = visible(stdout, contract)?;
        if !readings.is_empty() { self.record(&readings).await?; }
        Ok(())
    }

    pub async fn signal(&self, sensor: &str, passed: bool) -> Result<()> {
        self.record(&[Reading { sensor: sensor.into(), clause: None, passed, level: None }]).await
    }

    pub async fn private(&self, case: &Holdout, passed: bool) -> Result<()> {
        self.record(&[Reading { sensor: format!("private:{}", case.clause), clause: Some(&case.clause),
            passed, level: passed.then_some(EvidenceLevel::Tested) }]).await
    }

    async fn record(&self, readings: &[Reading<'_>]) -> Result<()> {
        let request = self.request;
        let count = sqlx::query_scalar::<_, i64>("WITH lease AS (
            SELECT id FROM factory_pending_starts WHERE org_id=$1 AND factory_project_id=$2
              AND id::text=$3 AND claim_generation=$4 AND lease_owner=$5
              AND status='leased' AND lease_expires_at>clock_timestamp() AND verification_repository=$11
              AND verification_base=$10 FOR SHARE
        ), saved AS (
            INSERT INTO factory_gate_observations
              (org_id,project_id,task_id,generation,worker_id,request_id,repository,package,sensor,clause,passed,level)
            SELECT $1,$2,lease.id::uuid,$4,$5,$6::uuid,$7,$8,t.sensor,t.clause,t.passed,t.level
            FROM lease CROSS JOIN jsonb_to_recordset($9) AS t(sensor text,clause text,passed boolean,level text)
            ON CONFLICT DO NOTHING RETURNING sensor
        ) SELECT count(*) FROM lease")
            .bind(self.org).bind(self.project).bind(&request.task_id).bind(i64::try_from(request.generation)?)
            .bind(&request.worker_id).bind(uuid::Uuid::parse_str(&request.request_id)?)
            .bind(blake3::hash(request.repository.as_bytes()).to_hex().to_string()).bind(&request.package)
            .bind(sqlx::types::Json(readings)).bind(&request.base).bind(&request.repository).fetch_one(self.pool).await?;
        if count != 1 { return Err("verification observation lease expired".into()); }
        Ok(())
    }

    pub async fn regressions(&self) -> Result<Vec<Holdout>> {
        let rows: Vec<(String,String,String)> = sqlx::query_as("SELECT clause,case_digest,source
            FROM factory_promoted_cases WHERE org_id=$1 AND project_id=$2 AND repository=$3 AND package=$4
            ORDER BY promoted_at,case_digest LIMIT 33")
            .bind(self.org).bind(self.project).bind(self.repository()).bind(&self.request.package)
            .fetch_all(self.pool).await?;
        if rows.len() > 32 { return Err("integrate promoted regressions into the trusted branch".into()); }
        rows.into_iter().map(|(clause,digest,source)| {
            if blake3::hash(source.as_bytes()).to_hex().as_str() != digest { return Err("altered regression case".into()); }
            Ok(Holdout { clause: format!("regression:{clause}"), source: source.into_bytes() })
        }).collect()
    }

    fn repository(&self) -> String {
        blake3::hash(self.request.repository.as_bytes()).to_hex().to_string()
    }

    pub async fn promote(&self, case: &Holdout) -> Result<()> {
        let request = self.request;
        sqlx::query("INSERT INTO factory_promoted_cases
            (org_id,project_id,repository,package,clause,case_digest,source,task_id,generation)
            SELECT $1,$2,$3,$4,$5,$6,$7,id::uuid,$9 FROM factory_pending_starts
            WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$8 AND claim_generation=$9
              AND status='leased' AND lease_owner=$10 AND lease_expires_at>clock_timestamp()
              AND verification_repository=$11 AND verification_base=$12
            ON CONFLICT DO NOTHING")
            .bind(self.org).bind(self.project).bind(self.repository()).bind(&request.package)
            .bind(&case.clause).bind(blake3::hash(&case.source).to_hex().to_string())
            .bind(std::str::from_utf8(&case.source)?).bind(&request.task_id).bind(i64::try_from(request.generation)?)
            .bind(&request.worker_id).bind(&request.repository).bind(&request.base).execute(self.pool).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observations_distinguish_provenance_and_preserve_failure() -> Result<()> {
        let output = "test spec_012_property_bound ... ok\ntest other ... FAILED\ntest other ... ok\ntest skip ... ignored";
        let rows = visible(output, true)?;
        let linked = rows.iter().find(|r| r.clause == Some("012")).ok_or("missing clause")?;
        assert_eq!(linked.level, Some(EvidenceLevel::PropertyTested));
        assert!(rows.iter().any(|r| r.sensor == "contract:other" && !r.passed && r.level.is_none()));
        assert!(!rows.iter().any(|r| r.sensor.ends_with("skip")));
        assert!(visible(output, false)?.iter().all(|r| r.clause.is_none()));
        Ok(())
    }
}
