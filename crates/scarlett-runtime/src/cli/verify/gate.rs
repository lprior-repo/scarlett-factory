use super::{Candidate, CargoVerificationCommand, EditRules, RejectionCode, Result, Verification,
    cargo_format, cargo_test, gate_policy::Policy, holdouts, report_detailed_rejection,
    run_cargo, verified_test_count};
use crate::sandbox::{JobOutcome, JobRequest, JobStatus, rust_gate::RustCheck};
use scarlett_types::Domain;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::Path, time::Instant};
use tokio::sync::watch;

mod verdict;
#[cfg(test)]
mod tests;

pub(super) struct Runner<'a> {
    pub v: &'a Verification,
    pub candidate: &'a Candidate<'a>,
    pub policy: &'a Policy,
    pub rules: &'a EditRules,
    pub scratch: &'a Path,
    pub cancel: &'a watch::Receiver<bool>,
    pub artifact: &'a str,
    pub toolchain: &'a str,
}

#[derive(Default)]
pub(super) struct Evidence {
    pub stdout: String,
    pub contract_tests: Vec<Value>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Step {
    Format, Check, Clippy, ContractTests, ClauseTests, RemainingTests, DocTests, Properties,
    Mutants, Miri, Kani, Fuzz, Benchmarks, Semver, Deny, Audit, CleanCheck, CleanTests, MoonCi,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status { NotApplicable, NotRun, Passed, Failed, Unavailable }

pub fn permitted_steps(steps: &Value) -> Option<Vec<Value>> {
    let rows = steps.as_array()?;
    if rows.is_empty() || rows.len() > 160 { return None; }
    rows.iter().map(|row| {
        let step: Step = serde_json::from_value(row["step"].clone()).ok()?;
        let status: Status = serde_json::from_value(row["status"].clone()).ok()?;
        let message = matches!(status, Status::Failed | Status::Unavailable)
            .then(|| verdict::diagnostic(step, status));
        let target = row["target"].as_str().filter(|s| crate::sandbox::rust_gate::identifier(s).is_ok());
        let mut counts = json!({});
        for key in ["passed", "cases", "caught", "missed", "seconds", "unwind", "p50Ns", "p99Ns", "allocations"] {
            if let Some(n) = row["counts"][key].as_u64() { counts[key] = json!(n); }
        }
        Some(json!({"step":step,"status":status,"durationMs":row["durationMs"].as_u64()?,
            "diagnostic":message,"target":target,"counts":counts}))
    }).collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row<'a> {
    step: Step,
    status: Status,
    target: Option<&'a str>,
    duration_ms: u64,
    diagnostic: Option<&'static str>,
    counts: Value,
    #[serde(skip)]
    index: usize,
}

fn plan<'a>(policy: &'a Policy, clauses: &'a [String], has_contracts: bool, unsafe_edit: bool,
    merge: bool) -> Vec<Row<'a>> {
    use Step::*;
    let strict = matches!(policy.domain, Domain::Core | Domain::Platform);
    let mut rows = Vec::new();
    let mut add = |step, enabled, target, index| rows.push(Row {
        step, status: if enabled { Status::NotRun } else { Status::NotApplicable },
        target, duration_ms: 0, diagnostic: None, counts: json!({}), index,
    });
    for step in [Format, Check, Clippy] { add(step, true, None, 0); }
    add(ContractTests, has_contracts, None, 0);
    if clauses.is_empty() { add(ClauseTests, false, None, 0); }
    for (index, clause) in clauses.iter().enumerate() { add(ClauseTests, true, Some(clause.as_str()), index); }
    add(RemainingTests, true, None, 0);
    add(DocTests, strict, None, 0);
    if policy.properties.is_empty() { add(Properties, true, None, 0); }
    for (index, name) in policy.properties.iter().enumerate() { add(Properties, true, Some(name.as_str()), index); }
    add(Mutants, strict || policy.domain == Domain::Transformation, None, 0);
    add(Miri, strict && unsafe_edit, None, 0);
    if policy.critical.is_empty() { add(Kani, false, None, 0); }
    for (index, critical) in policy.critical.iter().enumerate() {
        add(Kani, true, Some(critical.function.as_str()), index);
    }
    if policy.fuzz_targets.is_empty() { add(Fuzz, false, None, 0); }
    for (index, target) in policy.fuzz_targets.iter().enumerate() { add(Fuzz, true, Some(target.as_str()), index); }
    if policy.benchmarks.is_empty() { add(Benchmarks, false, None, 0); }
    for (index, budget) in policy.benchmarks.iter().enumerate() {
        add(Benchmarks, true, Some(budget.clause.as_str()), index);
    }
    for step in [Semver, Deny, Audit] { add(step, strict, None, 0); }
    add(CleanCheck, true, None, 0);
    add(CleanTests, true, None, 0);
    add(MoonCi, merge, None, 0);
    rows
}

impl Runner<'_> {
    pub(super) fn fingerprint(&self) -> Result<String> {
        let mut hash = blake3::Hasher::new();
        hash.update(b"isolated-rust-v1:offline:locked:1000:60:2");
        hash.update(&serde_json::to_vec(self.policy)?);
        for case in &self.candidate.holdouts {
            hash.update(blake3::hash(case.clause.as_bytes()).as_bytes());
            hash.update(blake3::hash(&case.source).as_bytes());
        }
        if let Some(path) = self.candidate.moon_ci { hash.update(path.as_os_str().as_encoded_bytes()); }
        Ok(hash.finalize().to_hex().to_string())
    }

    pub(super) async fn run(&self, fingerprint: &str) -> Result<Evidence> {
        self.policy.validate()?;
        let unsafe_edit = !self.v.git(&["diff", "--cached", "--name-only", "--no-ext-diff",
            "--no-textconv", "-G", "(^|[^[:alnum:]_])unsafe([^[:alnum:]_]|$)", &self.v.base, "--", "*.rs"])?.is_empty();
        let mut rows = plan(self.policy, &self.v.require_tests, !self.candidate.holdouts.is_empty(),
            unsafe_edit, self.candidate.moon_ci.is_some());
        let mut evidence = Evidence::default();
        self.save(&rows, false, fingerprint).await?;
        for index in 0..rows.len() {
            let row = &mut rows[index];
            if row.status != Status::NotRun { continue; }
            if *self.cancel.borrow() { return Err("verification was cancelled".into()); }
            let start = Instant::now();
            let result = self.execute(row, &mut evidence).await;
            row.duration_ms = u64::try_from(start.elapsed().as_millis())?;
            if let Err(error) = &result {
                if row.status == Status::NotRun {
                    row.status = if error.is::<crate::sandbox::SandboxError>() { Status::Unavailable } else { Status::Failed };
                }
                if row.diagnostic.is_none() { row.diagnostic = Some(verdict::diagnostic(row.step, row.status)); }
            } else {
                row.status = Status::Passed;
            }
            let unavailable = row.status == Status::Unavailable;
            let format = row.step == Step::Format;
            self.save(&rows, false, fingerprint).await?;
            if let Some(recorder) = &self.candidate.recorder {
                if format { recorder.signal("format", result.is_ok()).await?; }
                if unavailable { recorder.signal("verifier_unavailable", false).await?; }
            }
            result?;
        }
        self.v.check(&self.v.tree)?;
        self.save(&rows, true, fingerprint).await?;
        Ok(evidence)
    }

    async fn save(&self, rows: &[Row<'_>], passed: bool, policy: &str) -> Result<()> {
        let Some(recorder) = &self.candidate.recorder else { return Ok(()) };
        let request = recorder.request;
        let saved = sqlx::query("WITH lease AS (
            SELECT id FROM factory_pending_starts WHERE org_id=$1 AND factory_project_id=$2
            AND id::text=$3 AND claim_generation=$4 AND status='leased' AND lease_owner=$5
            AND lease_expires_at>clock_timestamp() AND verification_repository=$6 AND verification_base=$7 FOR SHARE
        ) INSERT INTO factory_rust_gate_runs AS g
            (org_id,factory_project_id,task_id,generation,base,request_id,tree,artifact_id,package,policy,toolchain,steps,passed,input_digest)
            SELECT $1,$2,lease.id::text,$4,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16 FROM lease
            ON CONFLICT (org_id,factory_project_id,task_id,generation,request_id) DO UPDATE
            SET steps=excluded.steps,passed=excluded.passed,updated_at=clock_timestamp()
            WHERE g.base=excluded.base AND g.tree=excluded.tree AND g.artifact_id=excluded.artifact_id
            AND g.package=excluded.package AND g.policy=excluded.policy AND g.toolchain=excluded.toolchain
            AND g.input_digest=excluded.input_digest")
            .bind(recorder.org).bind(recorder.project).bind(&request.task_id).bind(i64::try_from(request.generation)?)
            .bind(&request.worker_id).bind(&request.repository).bind(&self.v.base).bind(&request.request_id)
            .bind(&self.v.tree).bind(self.artifact).bind(&self.v.package).bind("scarlett-cargo-v1").bind(self.toolchain)
            .bind(sqlx::types::Json(rows)).bind(passed).bind(policy).execute(recorder.pool).await?;
        if saved.rows_affected() != 1 { return Err("Rust gate lease or candidate changed".into()); }
        Ok(())
    }

    async fn execute(&self, row: &mut Row<'_>, evidence: &mut Evidence) -> Result<()> {
        use Step::*;
        let v = self.v;
        let request = |check| JobRequest::RustGate { package: v.package.clone(), check };
        let job = match row.step {
            ContractTests => {
                evidence.contract_tests = holdouts::evaluate(v, self.rules, &self.candidate.holdouts,
                    self.scratch, self.cancel, self.candidate.recorder.as_ref(), self.candidate.policy_package).await?;
                row.counts = json!({"passed":evidence.contract_tests.len()});
                return Ok(());
            }
            Format => return self.accept(row, cargo_format(v, self.scratch, self.cancel).await?),
            Check => JobRequest::CargoCheck { package: v.package.clone() },
            Clippy => request(RustCheck::Lint { pedantic: matches!(self.policy.domain, Domain::Core | Domain::Platform) }),
            ClauseTests => request(RustCheck::Clause { test: row.target.ok_or("missing clause test")?.into() }),
            RemainingTests => request(RustCheck::Remaining { clauses: v.require_tests.clone() }),
            DocTests => request(RustCheck::Doc),
            Properties => request(RustCheck::Properties { test: row.target.map(str::to_owned) }),
            Mutants => request(RustCheck::Mutants { base: v.base.clone() }),
            Miri => request(RustCheck::Miri),
            Kani => {
                let critical = self.policy.critical.get(row.index).ok_or("missing critical function")?;
                row.counts = json!({"unwind":critical.unwind});
                request(RustCheck::Kani { harness: critical.harness.clone(), unwind: critical.unwind })
            }
            Fuzz => request(RustCheck::Fuzz { target: row.target.ok_or("missing fuzz target")?.into() }),
            Benchmarks => {
                let budget = self.policy.benchmarks.get(row.index).ok_or("missing performance budget")?;
                request(RustCheck::Benchmark { target: budget.target.clone() })
            }
            Semver => request(RustCheck::Semver { base: v.base.clone() }),
            Deny => request(RustCheck::Deny),
            Audit => request(RustCheck::Audit),
            CleanCheck => request(RustCheck::CleanCheck),
            CleanTests => return self.certify(row, evidence).await,
            MoonCi => JobRequest::MoonCi { executable: self.candidate.moon_ci.ok_or("no merge tool")?.to_owned(), base: v.base.clone() },
        };
        let outcome = run_cargo(v, self.scratch, job, self.cancel, None).await?;
        self.accept(row, outcome)
    }

    fn accept(&self, row: &mut Row<'_>, outcome: JobOutcome) -> Result<()> {
        if let Err(status) = verdict::assess(row, &outcome, self.policy) {
            row.status = status;
            let code = if row.step == Step::Format && status == Status::Failed {
                RejectionCode::FormattingFailed
            } else { RejectionCode::VerificationFailed };
            return Err(report_detailed_rejection(&self.v.store, code,
                Some(verdict::diagnostic(row.step, status).into())));
        }
        Ok(())
    }

    async fn certify(&self, row: &mut Row<'_>, evidence: &mut Evidence) -> Result<()> {
        let v = self.v;
        let warm = cargo_test(v, self.scratch, self.cancel, None).await?;
        if let Some(recorder) = &self.candidate.recorder { recorder.tests(&warm.stdout, false).await?; }
        let mut warm = warm;
        let stdout = std::mem::take(&mut warm.stdout);
        self.accept(row, warm)?;
        let count = |output: &str| verified_test_count(&v.store, CargoVerificationCommand::UnfilteredTest, output, &v.require_tests);
        let passed = count(&stdout)?;
        if self.candidate.expected_passed.is_some_and(|n| n != passed) {
            return super::reject(&v.store, RejectionCode::Mismatch);
        }
        let request = JobRequest::RustGate { package: v.package.clone(), check: RustCheck::CleanTest };
        let mut clean = run_cargo(v, self.scratch, request, self.cancel, None).await?;
        let clean_stdout = std::mem::take(&mut clean.stdout);
        self.accept(row, clean)?;
        if count(&clean_stdout)? != passed || !verdict::same_tests(&stdout, &clean_stdout) {
            row.diagnostic = Some("Clean and incremental test results disagree; certification blocked.");
            return super::reject(&v.store, RejectionCode::Mismatch);
        }
        row.counts = json!({"passed":passed});
        evidence.stdout = clean_stdout;
        Ok(())
    }
}
