use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Transaction};
use std::{collections::{BTreeSet, BTreeMap}, io::Read, path::Path};

pub(crate) mod evidence;

const MAX_MEMBERS: usize = 256;
const MAX_BYTES: u64 = 1_048_576;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database trial operation failed")]
    Database(#[from] sqlx::Error),
    #[error("invalid trial record: {0}")]
    Invalid(&'static str),
    #[error("trial already frozen")]
    Frozen,
    #[error("trial is not frozen or the observation window has not ended")]
    Unavailable,
    #[error("invalid trial JSON")]
    Json(#[from] serde_json::Error),
    #[error("cannot read manifest")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub org_id: String,
    pub trial_id: String,
    pub baseline_project: String,
    pub candidate_project: String,
    pub observation_start: DateTime<Utc>,
    pub observation_end: DateTime<Utc>,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub id: String,
    pub baseline_item: String,
    pub candidate_item: String,
    pub revision: String,
    pub baseline_repository: String,
    pub baseline_destination: String,
    pub candidate_repository: String,
    pub candidate_destination: String,
    pub weight: u32,
    pub clauses: BTreeSet<String>,
    pub gates: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Origin { Manual, Autonomous, Unknown }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Accepted {
    pub run_id: String,
    pub effect_id: String,
    pub pending_start_id: String,
    pub revision: String,
    pub verifier_enrollment: String,
    pub started_at: DateTime<Utc>,
    pub integrated_at: DateTime<Utc>,
    pub origin: Origin,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outcome {
    pub id: String,
    pub accepted: Option<Accepted>,
    pub all_cost_microusd: Option<i64>,
    pub queued_at: Option<DateTime<Utc>>,
    pub retries: i64,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub baseline: Vec<Outcome>,
    pub candidate: Vec<Outcome>,
}

#[derive(Debug, Serialize)]
pub struct Cohort {
    pub accepted_weight: u64,
    pub integrations: usize,
    pub unresolved: usize,
    pub manual: usize,
    pub autonomous: usize,
    pub unknown_origin: usize,
    pub cost_microusd: Option<i64>,
    pub outcomes_per_dollar: Option<f64>,
    pub integrations_per_hour: f64,
    pub elapsed_hours: f64,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: &'static str,
    pub manifest: Manifest,
    pub evidence: Snapshot,
    pub baseline: Cohort,
    pub candidate: Cohort,
    pub quality_equivalent: bool,
    pub productivity_ratio: Option<f64>,
    pub measured_speedup: Option<f64>,
}

fn valid_text(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
}

fn valid_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn valid_repository(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "https" | "http" | "git" | "ssh")
        && url.password().is_none() && url.query().is_none() && url.fragment().is_none()
        && (url.username().is_empty() || (url.scheme() == "ssh" && url.username() == "git")))
}

impl Manifest {
    pub(crate) fn validate(&self) -> Result<(), Error> {
        if ![&self.org_id, &self.trial_id, &self.baseline_project, &self.candidate_project].iter().all(|s| valid_text(s))
            || self.baseline_project == self.candidate_project
            || (self.observation_end - self.observation_start).num_milliseconds() <= 0
            || self.members.is_empty() || self.members.len() > MAX_MEMBERS {
            return Err(Error::Invalid("manifest identity, window or membership"));
        }
        let mut ids = BTreeSet::new();
        let mut baseline = BTreeSet::new();
        let mut candidate = BTreeSet::new();
        for m in &self.members {
            if ![&m.id, &m.baseline_item, &m.candidate_item, &m.baseline_repository, &m.baseline_destination,
                &m.candidate_repository, &m.candidate_destination].iter().all(|s| valid_text(s))
                || !valid_repository(&m.baseline_repository) || !valid_repository(&m.candidate_repository)
                || !valid_sha(&m.revision) || m.weight == 0 || !ids.insert(&m.id)
                || !baseline.insert(&m.baseline_item) || !candidate.insert(&m.candidate_item)
                || m.clauses.is_empty() || m.gates.is_empty() || m.clauses.len() > 128 || m.gates.len() > 128
                || !m.clauses.iter().chain(&m.gates).all(|s| valid_text(s)) {
                return Err(Error::Invalid("member identity, revision, weight, clauses or gates"));
            }
        }
        Ok(())
    }
}

pub fn read_manifest(path: &Path) -> Result<Manifest, Error> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES { return Err(Error::Invalid("manifest too large")); }
    Ok(serde_json::from_slice(&bytes)?)
}

pub async fn connect() -> Result<PgPool, Error> {
    let url = std::env::var("DATABASE_URL").map_err(|_| Error::Invalid("DATABASE_URL is required"))?;
    Ok(sqlx::postgres::PgPoolOptions::new().max_connections(2).connect(&url).await?)
}

pub async fn freeze(pool: &PgPool, manifest: &Manifest) -> Result<(), Error> {
    manifest.validate()?;
    let result = sqlx::query("INSERT INTO factory_trial_manifests
        (org_id,trial_id,observation_start,observation_end,manifest)
        VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")
        .bind(&manifest.org_id).bind(&manifest.trial_id)
        .bind(manifest.observation_start).bind(manifest.observation_end)
        .bind(sqlx::types::Json(manifest)).execute(pool).await?;
    if result.rows_affected() != 1 { return Err(Error::Frozen); }
    Ok(())
}

async fn load_manifest(tx: &mut Transaction<'_, Postgres>, org: &str, trial: &str) -> Result<Manifest, Error> {
    let row: Option<(sqlx::types::Json<Manifest>,)> = sqlx::query_as("SELECT manifest FROM factory_trial_manifests
        WHERE org_id=$1 AND trial_id=$2 AND observation_end <= clock_timestamp()").bind(org).bind(trial)
        .fetch_optional(&mut **tx).await?;
    let (sqlx::types::Json(manifest),) = row.ok_or(Error::Unavailable)?;
    manifest.validate()?;
    Ok(manifest)
}

pub async fn capture(pool: &PgPool, org: &str, trial: &str) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await?;
    let manifest = load_manifest(&mut tx, org, trial).await?;
    let snapshot = evidence::capture(&mut tx, &manifest).await?;
    let inserted = sqlx::query("INSERT INTO factory_trial_acceptances (org_id,trial_id,evidence) VALUES ($1,$2,$3)
        ON CONFLICT DO NOTHING").bind(org).bind(trial).bind(sqlx::types::Json(&snapshot)).execute(&mut *tx).await?;
    if inserted.rows_affected() == 1 {
        evidence::index(&mut tx, &manifest, &snapshot).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn report(pool: &PgPool, org: &str, trial: &str) -> Result<Report, Error> {
    let mut tx = pool.begin().await?;
    let manifest = load_manifest(&mut tx, org, trial).await?;
    let (sqlx::types::Json(snapshot),): (sqlx::types::Json<Snapshot>,) = sqlx::query_as(
        "SELECT evidence FROM factory_trial_acceptances WHERE org_id=$1 AND trial_id=$2")
        .bind(org).bind(trial).fetch_optional(&mut *tx).await?.ok_or(Error::Unavailable)?;
    tx.commit().await?;
    compare(manifest, snapshot)
}

pub(crate) fn cohort(manifest: &Manifest, rows: &[Outcome]) -> Result<Cohort, Error> {
    let weights: BTreeMap<_,_> = manifest.members.iter().map(|m| (m.id.as_str(), u64::from(m.weight))).collect();
    if rows.len() != weights.len() { return Err(Error::Invalid("incomplete acceptance snapshot")); }
    let mut seen = BTreeSet::new();
    let mut effects = BTreeSet::new();
    let mut accepted_weight = 0_u64;
    let mut manual = 0;
    let mut autonomous = 0;
    let mut unknown_origin = 0;
    let mut cost = Some(0_i64);
    let mut queued: Option<DateTime<Utc>> = None;
    let mut completed: Option<DateTime<Utc>> = None;
    for row in rows {
        let weight = weights.get(row.id.as_str()).ok_or(Error::Invalid("unexpected outcome"))?;
        if !seen.insert(&row.id) { return Err(Error::Invalid("duplicate outcome")); }
        if let Some(at) = row.queued_at { queued = Some(queued.map_or(at, |other| at.min(other))); }
        if let Some(at) = row.completed_at { completed = Some(completed.map_or(at, |other| at.max(other))); }
        cost = cost.zip(row.all_cost_microusd).and_then(|(sum, value)| sum.checked_add(value));
        if let Some(accepted) = &row.accepted {
            if !effects.insert(&accepted.effect_id) { return Err(Error::Invalid("duplicate integration")); }
            accepted_weight += *weight;
            let at = accepted.integrated_at;
            completed = Some(completed.map_or(at, |other| at.max(other)));
            match accepted.origin { Origin::Manual => manual += 1, Origin::Autonomous => autonomous += 1, Origin::Unknown => unknown_origin += 1 }
        }
    }
    let elapsed_hours = (completed.unwrap_or(manifest.observation_end) - queued.unwrap_or(manifest.observation_start))
        .num_microseconds().filter(|us| *us > 0).ok_or(Error::Invalid("observed duration"))? as f64 / 3_600_000_000.0;
    let integrations = effects.len();
    Ok(Cohort { accepted_weight, integrations, unresolved: rows.len() - integrations, manual, autonomous, unknown_origin,
        cost_microusd: cost, outcomes_per_dollar: cost.filter(|v| *v > 0).map(|v| accepted_weight as f64 * 1_000_000.0 / v as f64),
        integrations_per_hour: integrations as f64 / elapsed_hours, elapsed_hours })
}

fn compare(manifest: Manifest, evidence: Snapshot) -> Result<Report, Error> {
    let baseline = cohort(&manifest, &evidence.baseline)?;
    let candidate = cohort(&manifest, &evidence.candidate)?;
    let quality_equivalent = baseline.unresolved == 0 && candidate.unresolved == 0
        && baseline.unknown_origin == 0 && candidate.unknown_origin == 0
        && evidence.baseline.iter().zip(&evidence.candidate).all(|(left,right)|
            left.id == right.id && left.accepted.as_ref().zip(right.accepted.as_ref())
                .is_some_and(|(left,right)| left.origin == right.origin));
    let productivity_ratio = baseline.outcomes_per_dollar.filter(|v| *v > 0.0)
        .zip(candidate.outcomes_per_dollar).map(|(b,c)| c/b);
    let measured_speedup = productivity_ratio.filter(|_| quality_equivalent)
        .map(|_| baseline.elapsed_hours / candidate.elapsed_hours);
    Ok(Report { schema: "scarlett.trusted-cohort.v1", manifest, evidence, baseline, candidate, quality_equivalent, productivity_ratio, measured_speedup })
}

#[cfg(test)]
mod tests;
