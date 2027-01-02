mod trusted_trial;
#[path = "factory_benchmark/measurement.rs"]
mod measurement;
#[path = "factory_benchmark/research.rs"]
mod research;

use scarlett_core::benchmark::{Audit, Environment, Report, WorkKind};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sqlx::{PgPool, types::Json};
use std::{collections::{BTreeMap, BTreeSet}, io::Read, path::Path};
use trusted_trial::{Error, Manifest, Outcome};

const USAGE: &str = "usage: factory_benchmark freeze PLAN.json | capture ORG PROJECT TRIAL AUDIT.json | report ORG PROJECT TRIAL";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Arms<T> {
    conventional: T,
    release: T,
    candidate: T,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Boundary {
    kind: WorkKind,
    release_item: String,
    release_repository: String,
    release_destination: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    manifest: Manifest,
    release_project: String,
    boundaries: BTreeMap<String, Boundary>,
    environments: Arms<Environment>,
    research: Option<research::Program>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Assessment {
    costs_and_quality: Arms<Audit>,
    inventory: Option<research::Inventory>,
}

fn valid(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

impl Plan {
    fn release_manifest(&self) -> Result<Manifest, Error> {
        self.manifest.validate()?;
        if self.release_project == self.manifest.baseline_project
            || self.manifest.members.len() != self.boundaries.len()
            || self.boundaries.values().map(|b| b.kind).collect::<BTreeSet<_>>().len() != 5 {
            return Err(Error::Invalid("require distinct projects and all five work categories"));
        }
        for env in [&self.environments.conventional, &self.environments.release, &self.environments.candidate] {
            if ![&env.version, &env.tools, &env.hardware, &env.energy_accounting].iter().all(|s| valid(s)) {
                return Err(Error::Invalid("document version, tools, hardware and energy for every arm"));
            }
        }
        if let Some(program) = &self.research { program.validate()?; }
        let mut release = self.manifest.clone();
        release.baseline_project.clone_from(&self.release_project);
        for member in &mut release.members {
            let frozen = self.boundaries.get(&member.id).ok_or(Error::Invalid("missing boundary"))?;
            member.baseline_item.clone_from(&frozen.release_item);
            member.baseline_repository.clone_from(&frozen.release_repository);
            member.baseline_destination.clone_from(&frozen.release_destination);
        }
        release.validate()?;
        Ok(release)
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, Error> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(1_048_577).read_to_end(&mut bytes)?;
    if bytes.len() > 1_048_576 { return Err(Error::Invalid("file exceeds 1 MiB")); }
    Ok(serde_json::from_slice(&bytes)?)
}

async fn freeze(pool: &PgPool, plan: &Plan) -> Result<(), Error> {
    plan.release_manifest()?;
    let m = &plan.manifest;
    let mut tx = pool.begin().await?;
    let found: i64 = sqlx::query_scalar("SELECT count(*) FROM public.projects WHERE org_id=$1
        AND id::text IN ($2,$3,$4)")
        .bind(&m.org_id).bind(&m.candidate_project).bind(&m.baseline_project).bind(&plan.release_project)
        .fetch_one(&mut *tx).await?;
    if found != 3 { return Err(Error::Invalid("three projects in the same organization required")); }
    if let Some(program) = &plan.research {
        research::require_baseline(&mut tx, m, program).await?;
    }
    let inserted = sqlx::query("INSERT INTO public.factory_benchmark_plans
        (org_id, project_id, trial_id, observation_start, observation_end, plan)
        SELECT $1,$2,$3,$4,$5,$6 WHERE $4 > clock_timestamp() ON CONFLICT DO NOTHING")
        .bind(&m.org_id).bind(&m.candidate_project).bind(&m.trial_id)
        .bind(m.observation_start).bind(m.observation_end).bind(Json(plan)).execute(&mut *tx).await?;
    if inserted.rows_affected() != 1 { return Err(Error::Frozen); }
    tx.commit().await?;
    Ok(())
}

async fn observe(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, plan: &Plan)
    -> Result<Arms<Vec<Outcome>>, Error> {
    let release = plan.release_manifest()?;
    let m = &plan.manifest;
    let mut rows = Arms { conventional: Vec::with_capacity(m.members.len()),
        release: Vec::with_capacity(m.members.len()), candidate: Vec::with_capacity(m.members.len()) };
    for (member, current) in m.members.iter().zip(&release.members) {
        rows.conventional.push(trusted_trial::evidence::observe(tx, m, member, true).await?);
        rows.release.push(trusted_trial::evidence::observe(tx, &release, current, true).await?);
        rows.candidate.push(trusted_trial::evidence::observe(tx, m, member, false).await?);
    }
    Ok(rows)
}

async fn capture(pool: &PgPool, org: &str, project: &str, trial: &str, audit: Assessment)
    -> Result<Report, Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await?;
    let Json(plan): Json<Plan> = sqlx::query_scalar("SELECT plan FROM public.factory_benchmark_plans
        WHERE org_id=$1 AND project_id=$2 AND trial_id=$3 AND observation_end <= clock_timestamp()")
        .bind(org).bind(project).bind(trial).fetch_optional(&mut *tx).await?.ok_or(Error::Unavailable)?;
    let rows = observe(&mut tx, &plan).await?;
    let report = measurement::report(&plan, &rows, &audit)?;
    let result = sqlx::query("INSERT INTO public.factory_benchmark_reports
        (org_id,project_id,trial_id,report,evidence) VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")
        .bind(org).bind(project).bind(trial).bind(Json(&report)).bind(Json((&rows, &audit)))
        .execute(&mut *tx).await?;
    if result.rows_affected() != 1 { return Err(Error::Frozen); }
    tx.commit().await?;
    Ok(report)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).take(6).collect();
    let result = match args.as_slice() {
        [action, path] if action == "freeze" => {
            let plan: Plan = read_json(Path::new(path))?;
            freeze(&trusted_trial::connect().await?, &plan).await?;
            println!("Frozen: {}", plan.manifest.trial_id);
            return Ok(());
        }
        [action, org, project, trial, path] if action == "capture" => {
            let audit = read_json(Path::new(path))?;
            capture(&trusted_trial::connect().await?, org, project, trial, audit).await?
        }
        [action, org, project, trial] if action == "report" => {
            let pool = trusted_trial::connect().await?;
            let Json(report): Json<Report> = sqlx::query_scalar("SELECT report FROM public.factory_benchmark_reports
                WHERE org_id=$1 AND project_id=$2 AND trial_id=$3")
                .bind(org).bind(project).bind(trial).fetch_optional(&pool).await.map_err(Error::Database)?
                .ok_or(Error::Unavailable)?;
            report
        }
        _ => return Err(USAGE.into()),
    };
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}

#[cfg(test)]
#[path = "factory_benchmark/tests.rs"]
mod tests;
