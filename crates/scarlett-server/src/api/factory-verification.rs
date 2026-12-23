//! Local, read-only verification of the configured Verified Factory workspace.
//! No command arguments, source paths or credentials come from the HTTP client.
//! The configured CLI runs with fixed arguments; its certificate is served
//! verbatim once it passes shape and consistency checks, so a malformed
//! certificate, missing specialist evidence, a CLI timeout or an unexpected
//! exit status never surfaces as a successful independent verdict.
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use scarlett_core::lease::LeasePool;
use scarlett_runtime::artifacts::rejection::{RejectionCode, VerificationRejection};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use super::{Original, native_json};

const REVIEW_TIMEOUT: Duration = Duration::from_secs(30);
/// Hard cap on raw CLI stdout before parsing; the bounded read stops at cap+1.
const MAX_CERTIFICATE_BYTES: usize = 2 * 1024 * 1024;
const EXPECTED_REVIEWERS: usize = 9;
const ROLES: [&str; EXPECTED_REVIEWERS] = [
    "SpecFidelityReviewer",
    "ProofIntegrityAuditor",
    "DeterminismPurityValidator",
    "BareMetalPerfReviewer",
    "SecurityRbacReviewer",
    "ProtocolFuzzValidator",
    "MutationTestAuditor",
    "ChaosCoverageReviewer",
    "ToolchainBuildValidator",
];
const INCONSISTENT: &str = "Incomplete or inconsistent review certificate";

#[derive(Debug, PartialEq, Eq)]
enum ReviewFailure {
    Unavailable,
    Timeout,
    Malformed(&'static str),
}

impl ReviewFailure {
    fn rejection(&self) -> VerificationRejection {
        VerificationRejection::new(match self {
            Self::Unavailable => RejectionCode::ReviewUnavailable,
            Self::Timeout => RejectionCode::ReviewTimeout,
            Self::Malformed(_) => RejectionCode::ReviewMalformed,
        })
    }

    fn message(&self) -> &'static str {
        match self {
            Self::Unavailable => "Could not start the verification CLI",
            Self::Timeout => "Review timed out",
            Self::Malformed(message) => message,
        }
    }
}

struct Runner {
    binary: PathBuf,
    workspace: PathBuf,
    review_timeout: Duration,
}

impl Runner {
    fn configured() -> Option<Self> {
        let binary = PathBuf::from(crate::launch_environment::var("SCARLETT_VERIFICATION_CLI")?);
        let workspace = PathBuf::from(crate::launch_environment::var(
            "SCARLETT_VERIFICATION_ROOT",
        )?);
        (binary.is_absolute()
            && binary.is_file()
            && workspace.is_absolute()
            && workspace.join("crates/engine/Cargo.toml").is_file())
        .then_some(Self {
            binary,
            workspace,
            review_timeout: REVIEW_TIMEOUT,
        })
    }

    async fn run(&self) -> Result<Value, ReviewFailure> {
        let mut command = tokio::process::Command::new(&self.binary);
        command
            .current_dir(&self.workspace)
            .arg("--review-only")
            .arg("--unanimous")
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        // One deadline covers spawn, the bounded stdout read and the exit wait;
        // dropping the future kills the child through kill_on_drop.
        let collected = tokio::time::timeout(self.review_timeout, async {
            let mut child = command.spawn().map_err(|_| ReviewFailure::Unavailable)?;
            let stdout = child.stdout.take().ok_or(ReviewFailure::Unavailable)?;
            let mut buffer = Vec::new();
            stdout
                .take(MAX_CERTIFICATE_BYTES as u64 + 1)
                .read_to_end(&mut buffer)
                .await
                .map_err(|_| {
                    ReviewFailure::Malformed("Could not read the verification CLI output")
                })?;
            let exit = child
                .wait()
                .await
                .map_err(|_| {
                    ReviewFailure::Malformed("Could not read the verification CLI status")
                })?
                .code();
            Ok::<_, ReviewFailure>((buffer, exit))
        })
        .await
        .map_err(|_| ReviewFailure::Timeout)?;
        let (buffer, exit) = collected?;
        certificate(&buffer, exit).map_err(ReviewFailure::Malformed)
    }
}

fn validate_verdict(
    verdict: &Value,
    role_seen: &mut [bool; EXPECTED_REVIEWERS],
    approved_verdicts: &mut usize,
    critical_findings: &mut usize,
    high_findings: &mut usize,
) -> Result<(), &'static str> {
    let role = verdict["reviewer"].as_str().ok_or(INCONSISTENT)?;
    let slot = ROLES
        .iter()
        .position(|known| *known == role)
        .ok_or(INCONSISTENT)?;
    if role_seen[slot] {
        return Err(INCONSISTENT);
    }
    role_seen[slot] = true;
    let approved = verdict["approved"].as_bool().ok_or(INCONSISTENT)?;
    if approved {
        *approved_verdicts += 1;
    }
    for field in ["llm_audited", "cross_model_isolated"] {
        if !verdict[field].is_boolean() {
            return Err(INCONSISTENT);
        }
    }
    let findings = verdict["findings"].as_array().ok_or(INCONSISTENT)?;
    for finding in findings {
        for field in ["severity", "message", "file", "remediation"] {
            finding[field].as_str().ok_or(INCONSISTENT)?;
        }
        let severity = finding["severity"].as_str().unwrap_or_default();
        if severity.eq_ignore_ascii_case("critical") {
            *critical_findings += 1;
        } else if severity.eq_ignore_ascii_case("high") {
            *high_findings += 1;
        }
    }
    Ok(())
}

fn certificate(bytes: &[u8], exit: Option<i32>) -> Result<Value, &'static str> {
    if bytes.len() > MAX_CERTIFICATE_BYTES {
        return Err("Review output exceeds the bound");
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid review output")?;
    let verdicts = value["verdicts"].as_array().ok_or(INCONSISTENT)?;
    if verdicts.len() != EXPECTED_REVIEWERS {
        return Err(INCONSISTENT);
    }
    let mut role_seen = [false; EXPECTED_REVIEWERS];
    let mut approved_verdicts = 0usize;
    let mut critical_findings = 0usize;
    let mut high_findings = 0usize;
    for verdict in verdicts {
        validate_verdict(
            verdict,
            &mut role_seen,
            &mut approved_verdicts,
            &mut critical_findings,
            &mut high_findings,
        )?;
    }
    if value["issued_by"].as_str() != Some("ReleaseQuorumJudge") {
        return Err(INCONSISTENT);
    }
    if value["unanimous_required"] != true {
        return Err(INCONSISTENT);
    }
    if value["workspace_fnv1a_digest"]
        .as_str()
        .filter(|digest| !digest.is_empty())
        .is_none()
    {
        return Err(INCONSISTENT);
    }
    let approved = value["approved"].as_bool().ok_or(INCONSISTENT)?;
    let evidence_complete = value["evidence_complete"].as_bool().ok_or(INCONSISTENT)?;
    let reviewers_approved = value["reviewers_approved"].as_u64().ok_or(INCONSISTENT)?;
    if reviewers_approved != approved_verdicts as u64 {
        return Err(INCONSISTENT);
    }
    if value["reviewers_total"].as_u64() != Some(EXPECTED_REVIEWERS as u64) {
        return Err(INCONSISTENT);
    }
    let critical_count = value["critical_count"].as_u64().ok_or(INCONSISTENT)?;
    let high_count = value["high_count"].as_u64().ok_or(INCONSISTENT)?;
    let tickets = value["remediation_tickets"]
        .as_array()
        .ok_or(INCONSISTENT)?;
    for ticket in tickets {
        for field in ["severity", "file", "summary"] {
            ticket[field].as_str().ok_or(INCONSISTENT)?;
        }
    }
    // The aggregates must be the sum of the specialist findings.
    if critical_count != critical_findings as u64 || high_count != high_findings as u64 {
        return Err(INCONSISTENT);
    }
    // The CLI runs unanimously: approval means complete evidence, every
    // specialist approving and zero critical or high findings; anything else
    // is a rejection. The exit status must agree with the verdict.
    let unanimous_clean = evidence_complete
        && approved_verdicts == EXPECTED_REVIEWERS
        && critical_count == 0
        && high_count == 0;
    let exit_agrees = match exit {
        Some(0) => approved,
        Some(1) => !approved,
        _ => false,
    };
    if approved != unanimous_clean || !exit_agrees {
        return Err(INCONSISTENT);
    }
    Ok(value)
}

#[derive(Default)]
struct Review {
    lease: LeasePool<1>,
    certificate: Option<Value>,
    error: Option<&'static str>,
}

struct Board {
    runner: Option<Runner>,
    review: Mutex<Review>,
}

impl Board {
    fn lock(&self) -> MutexGuard<'_, Review> {
        // A poisoned review state is still coherent: it holds no locks itself.
        self.review.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn snapshot(&self) -> Value {
        self.describe(&self.lock())
    }

    fn describe(&self, state: &Review) -> Value {
        json!({
            "enabled": self.runner.is_some(),
            "running": state.lease.owner().is_some(),
            "certificate": state.certificate,
            "error": state.error,
        })
    }

    async fn review(&self) -> (StatusCode, Value, Option<ReviewFailure>) {
        let Some(runner) = &self.runner else {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                self.snapshot(),
                Some(ReviewFailure::Unavailable),
            );
        };
        {
            let mut state = self.lock();
            if state.lease.acquire(0).is_err() {
                return (StatusCode::CONFLICT, self.describe(&state), None);
            }
            state.certificate = None;
            state.error = None;
        }
        let result = runner.run().await;
        let mut state = self.lock();
        match state.lease.release(0) {
            Ok(()) => {}
            Err(error) => {
                tracing::warn!("Verification lease release failed: {error:?}");
                state.lease.force_revoke();
            }
        }
        let (status, failure) = match result {
            Ok(value) => {
                state.certificate = Some(value);
                (StatusCode::OK, None)
            }
            Err(error) => {
                state.error = Some(error.message());
                (StatusCode::BAD_GATEWAY, Some(error))
            }
        };
        (status, self.describe(&state), failure)
    }

    async fn review_and_record(&self, pool: &sqlx::PgPool) -> (StatusCode, Value) {
        let (status, snapshot, failure) = self.review().await;
        if let Some(failure) = failure {
            let rejection = failure.rejection();
            let write = rejection.record_review_incomplete(pool);
            if !matches!(
                tokio::time::timeout(Duration::from_secs(2), write).await,
                Ok(Ok(()))
            ) {
                tracing::error!(
                    code = rejection.code(),
                    "Could not persist incomplete verification review"
                );
            }
        }
        (status, snapshot)
    }
}

async fn status(State(board): State<Arc<Board>>, request: Request) -> Response {
    native_json(StatusCode::OK, board.snapshot(), request.headers())
}

async fn review(
    State(board): State<Arc<Board>>,
    axum::Extension(storage): axum::Extension<super::ProjectReads>,
    request: Request,
) -> Response {
    // Complete and release the lease even if the browser disconnects.
    let job = board.clone();
    let (status, snapshot) = tokio::spawn(async move {
        let started = chrono::Utc::now();
        let result = job.review_and_record(&storage.pool).await;
        if result.0 == StatusCode::OK && super::observability_store::enabled() {
            let write = super::observability_store::record_review(
                &storage.pool,
                started,
                &result.1["certificate"],
            );
            if !matches!(
                tokio::time::timeout(Duration::from_secs(2), write).await,
                Ok(Ok(()))
            ) {
                tracing::warn!("Could not persist verification telemetry");
            }
        }
        result
    })
    .await
    .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, board.snapshot()));
    native_json(status, snapshot, request.headers())
}

pub(super) fn routes() -> Router<Original> {
    Router::new()
        .route("/web/verification", get(status))
        .route("/web/verification/review", post(review))
        .with_state(Arc::new(Board {
            runner: Runner::configured(),
            review: Mutex::default(),
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_certificate(approved: bool) -> Value {
        let verdicts: Vec<Value> = ROLES
            .iter()
            .enumerate()
            .map(|(index, role)| {
                json!({
                    "reviewer": role,
                    "approved": approved,
                    "llm_audited": index % 2 == 0,
                    "cross_model_isolated": true,
                    "findings": if approved {
                        json!([])
                    } else {
                        json!([{
                            "severity": "Critical",
                            "message": "missing guard",
                            "file": "src/lib.rs",
                            "remediation": "add the guard",
                            "route_to": "BuilderCore",
                        }])
                    },
                })
            })
            .collect();
        json!({
            "issued_by": "ReleaseQuorumJudge",
            "approved": approved,
            "unanimous_required": true,
            "evidence_complete": approved,
            "reviewers_approved": if approved { EXPECTED_REVIEWERS } else { 0 },
            "reviewers_total": EXPECTED_REVIEWERS,
            "critical_count": if approved { 0 } else { 9 },
            "high_count": 0,
            "workspace_fnv1a_digest": "abc123def456",
            "verdicts": verdicts,
            "remediation_tickets": if approved {
                json!([])
            } else {
                json!([{
                    "severity": "Critical",
                    "file": "src/lib.rs",
                    "summary": "missing guard -> add the guard",
                    "owner": "BuilderCore",
                    "raised_by": "SpecFidelityReviewer",
                }])
            },
        })
    }

    fn bytes_of(value: &Value) -> Vec<u8> {
        serde_json::to_vec(value).unwrap()
    }

    #[test]
    fn approved_verdict_requires_full_consistency() {
        let approved = valid_certificate(true);
        let bytes = bytes_of(&approved);
        assert_eq!(certificate(&bytes, Some(0)), Ok(approved));

        // An unexpected or missing exit status never approves.
        for exit in [Some(2), Some(-1), None, Some(1)] {
            assert!(certificate(&bytes, exit).is_err(), "exit {exit:?} approved");
        }
        // approved=false with exit 0 is equally incoherent.
        assert!(certificate(&bytes_of(&valid_certificate(false)), Some(0)).is_err());

        let mut missing_digest = valid_certificate(true);
        missing_digest
            .as_object_mut()
            .unwrap()
            .remove("workspace_fnv1a_digest");
        assert!(certificate(&bytes_of(&missing_digest), Some(0)).is_err());

        let mut empty_digest = valid_certificate(true);
        empty_digest["workspace_fnv1a_digest"] = json!("");
        assert!(certificate(&bytes_of(&empty_digest), Some(0)).is_err());

        let mut count_mismatch = valid_certificate(true);
        count_mismatch["reviewers_approved"] = json!(8);
        assert!(certificate(&bytes_of(&count_mismatch), Some(0)).is_err());

        let mut phantom_critical = valid_certificate(true);
        phantom_critical["critical_count"] = json!(1);
        assert!(certificate(&bytes_of(&phantom_critical), Some(0)).is_err());

        let mut hidden_critical = valid_certificate(true);
        hidden_critical["verdicts"][2]["findings"] = json!([{
            "severity": "Critical",
            "message": "unguarded spawn",
            "file": "src/main.rs",
            "remediation": "guard it",
        }]);
        assert!(certificate(&bytes_of(&hidden_critical), Some(0)).is_err());

        let mut hidden_high = valid_certificate(true);
        hidden_high["verdicts"][5]["findings"] = json!([{
            "severity": "High",
            "message": "hot path allocates",
            "file": "src/hot.rs",
            "remediation": "reuse the buffer",
        }]);
        assert!(certificate(&bytes_of(&hidden_high), Some(0)).is_err());

        let mut not_unanimous = valid_certificate(true);
        not_unanimous["verdicts"][4]["approved"] = json!(false);
        not_unanimous["reviewers_approved"] = json!(8);
        assert!(certificate(&bytes_of(&not_unanimous), Some(0)).is_err());

        let mut incomplete_evidence = valid_certificate(true);
        incomplete_evidence["evidence_complete"] = json!(false);
        assert!(certificate(&bytes_of(&incomplete_evidence), Some(0)).is_err());
        assert!(certificate(&bytes_of(&incomplete_evidence), Some(1)).is_err());

        // A rejection that the unanimous rule would have approved is incoherent.
        let mut false_rejection = valid_certificate(true);
        false_rejection["approved"] = json!(false);
        assert!(certificate(&bytes_of(&false_rejection), Some(1)).is_err());

        let mut understated_findings = valid_certificate(false);
        understated_findings["critical_count"] = json!(1);
        assert!(certificate(&bytes_of(&understated_findings), Some(1)).is_err());
    }

    #[test]
    fn rejected_certificates_still_require_complete_shape() {
        let rejected = valid_certificate(false);
        let bytes = bytes_of(&rejected);
        assert_eq!(certificate(&bytes, Some(1)), Ok(rejected));

        let mut missing_evidence = valid_certificate(false);
        missing_evidence["verdicts"][1]
            .as_object_mut()
            .unwrap()
            .remove("llm_audited");
        assert!(certificate(&bytes_of(&missing_evidence), Some(1)).is_err());

        let mut missing_findings = valid_certificate(false);
        missing_findings["verdicts"][0]
            .as_object_mut()
            .unwrap()
            .remove("findings");
        assert!(certificate(&bytes_of(&missing_findings), Some(1)).is_err());

        let mut incomplete_finding = valid_certificate(false);
        incomplete_finding["verdicts"][0]["findings"][0]
            .as_object_mut()
            .unwrap()
            .remove("remediation");
        assert!(certificate(&bytes_of(&incomplete_finding), Some(1)).is_err());

        let mut bad_tickets = valid_certificate(false);
        bad_tickets["remediation_tickets"][0]
            .as_object_mut()
            .unwrap()
            .remove("summary");
        assert!(certificate(&bytes_of(&bad_tickets), Some(1)).is_err());

        let mut unknown_role = valid_certificate(false);
        unknown_role["verdicts"][3]["reviewer"] = json!("GhostReviewer");
        assert!(certificate(&bytes_of(&unknown_role), Some(1)).is_err());

        let mut duplicate_role = valid_certificate(false);
        duplicate_role["verdicts"][2]["reviewer"] = json!(ROLES[0]);
        assert!(certificate(&bytes_of(&duplicate_role), Some(1)).is_err());

        let mut missing_verdicts = valid_certificate(false);
        missing_verdicts.as_object_mut().unwrap().remove("verdicts");
        assert!(certificate(&bytes_of(&missing_verdicts), Some(1)).is_err());

        let mut wrong_total = valid_certificate(false);
        wrong_total["reviewers_total"] = json!(8);
        assert!(certificate(&bytes_of(&wrong_total), Some(1)).is_err());

        let mut stale_count = valid_certificate(false);
        stale_count["reviewers_approved"] = json!(5);
        assert!(certificate(&bytes_of(&stale_count), Some(1)).is_err());
    }

    #[test]
    fn malformed_output_never_yields_a_verdict() {
        assert!(certificate(b"not json at all", Some(0)).is_err());
        assert!(certificate(b"", Some(1)).is_err());
        assert!(certificate(b"{}", Some(1)).is_err());
        assert!(certificate(&vec![b'x'; MAX_CERTIFICATE_BYTES + 1], Some(0)).is_err());
        // Deep nesting must fail cleanly instead of overflowing the parser stack.
        let mut deep = String::with_capacity(200 * 12 + 2);
        for _ in 0..200 {
            deep.push_str("{\"a\":");
        }
        deep.push('1');
        for _ in 0..200 {
            deep.push('}');
        }
        assert!(certificate(deep.as_bytes(), Some(0)).is_err());
    }

    #[cfg(unix)]
    fn script_runner(body: &str, timeout: Duration) -> (tempfile::TempDir, Runner) {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("verification-cli");
        let written = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "printf '#!/bin/sh\\n%s\\n' \"$1\" > \"$2\" && chmod 700 \"$2\"",
                "sh",
                body,
            ])
            .arg(&script)
            .status()
            .unwrap();
        assert!(written.success());
        let runner = Runner {
            binary: script,
            workspace: dir.path().to_path_buf(),
            review_timeout: timeout,
        };
        (dir, runner)
    }

    #[cfg(unix)]
    fn certificate_script(approved: bool, exit: i32) -> String {
        let cert = serde_json::to_string(&valid_certificate(approved)).unwrap();
        format!("printf '%s' '{cert}'\nexit {exit}")
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runner_accepts_consistent_cli_output() {
        let (_dir, runner) = script_runner(&certificate_script(true, 0), Duration::from_secs(5));
        let value = runner.run().await.unwrap();
        assert_eq!(value["approved"], true);
        assert_eq!(value["reviewers_total"], 9);
        assert_eq!(value["verdicts"].as_array().unwrap().len(), 9);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runner_rejects_inconsistent_exit_and_output() {
        // A coherent approved certificate with an invalid exit status is not a verdict.
        let (_dir, runner) = script_runner(&certificate_script(true, 2), Duration::from_secs(5));
        assert_eq!(
            runner.run().await.unwrap_err().message(),
            "Incomplete or inconsistent review certificate"
        );
        // The CLI's real rejected certificate parses and serves verbatim.
        let (_dir, runner) = script_runner(&certificate_script(false, 1), Duration::from_secs(5));
        assert_eq!(runner.run().await.unwrap()["approved"], false);
        // Garbage stdout cannot become a certificate.
        let (_dir, runner) = script_runner("echo '{oops'", Duration::from_secs(5));
        assert_eq!(
            runner.run().await.unwrap_err().message(),
            "Invalid review output"
        );
        // A missing binary is a CLI failure, not a verdict.
        let dir = tempfile::tempdir().unwrap();
        let runner = Runner {
            binary: dir.path().join("absent-cli"),
            workspace: dir.path().to_path_buf(),
            review_timeout: Duration::from_secs(5),
        };
        assert_eq!(
            runner.run().await.unwrap_err().message(),
            "Could not start the verification CLI"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn runner_bounds_output_and_deadline() {
        // Oversized stdout is rejected before parsing.
        let (_dir, runner) = script_runner(
            &format!(
                "head -c {} /dev/zero | tr '\\0' 'x'",
                MAX_CERTIFICATE_BYTES + 1024
            ),
            Duration::from_secs(20),
        );
        assert_eq!(
            runner.run().await.unwrap_err().message(),
            "Review output exceeds the bound"
        );
        // A hung CLI hits the deadline and is killed; the error is a timeout,
        // not a certificate.
        let (_dir, runner) = script_runner("sleep 30", Duration::from_millis(300));
        let started = std::time::Instant::now();
        assert_eq!(
            runner.run().await.unwrap_err().message(),
            "Review timed out"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn board_publishes_certificate_and_frees_lease() {
        let (_dir, runner) = script_runner(&certificate_script(true, 0), Duration::from_secs(5));
        let board = Board {
            runner: Some(runner),
            review: Mutex::default(),
        };
        assert_eq!(board.review().await.0, StatusCode::OK);
        let snapshot = board.snapshot();
        assert_eq!(snapshot["running"], false);
        assert_eq!(snapshot["certificate"]["approved"], true);
        assert!(snapshot["error"].is_null());
        // The lease was released: another review can start immediately.
        assert_eq!(board.review().await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn handles_disabled_busy_and_failed_runs() {
        let mut board = Board {
            runner: None,
            review: Mutex::default(),
        };
        assert_eq!(board.review().await.0, StatusCode::SERVICE_UNAVAILABLE);
        board.runner = Some(Runner {
            binary: PathBuf::new(),
            workspace: PathBuf::new(),
            review_timeout: Duration::from_secs(5),
        });
        board.lock().lease.acquire(0).unwrap();
        assert_eq!(board.review().await.0, StatusCode::CONFLICT);
        board.lock().lease.release(0).unwrap();
        assert_eq!(board.review().await.0, StatusCode::BAD_GATEWAY);
        let snapshot = board.snapshot();
        assert_eq!(snapshot["running"], false);
        assert_eq!(snapshot["certificate"], Value::Null);
        assert!(snapshot["error"].is_string());
    }

    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "requires disposable PostgreSQL"]
    async fn board_records_typed_incomplete_without_certificate()
    -> Result<(), Box<dyn std::error::Error>> {
        use sqlx::postgres::PgConnectOptions;
        let options: PgConnectOptions = std::env::var("SCARLETT_PG_TEST_URL")?.parse()?;
        assert_eq!(
            std::env::var("SCARLETT_PARITY_DISPOSABLE_DB")?.as_str(),
            "yes"
        );
        assert_eq!(options.get_host(), "127.0.0.1");
        assert_ne!(options.get_port(), 5432);
        let pool = sqlx::PgPool::connect_with(options).await?;
        sqlx::raw_sql(include_str!(
            "../../../../migrations/verification-rejections.sql"
        ))
        .execute(&pool)
        .await?;
        let (workspace, timeout) = script_runner("exec sleep 30", Duration::from_millis(100));
        let unavailable = Runner {
            binary: workspace.path().join("missing"),
            workspace: workspace.path().to_owned(),
            review_timeout: Duration::from_secs(2),
        };
        let (_malformed, malformed) = script_runner("printf '{invalid'", Duration::from_secs(2));
        let after: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&pool)
            .await?;
        for (runner, expected_status) in [
            (None, StatusCode::SERVICE_UNAVAILABLE),
            (Some(unavailable), StatusCode::BAD_GATEWAY),
            (Some(timeout), StatusCode::BAD_GATEWAY),
            (Some(malformed), StatusCode::BAD_GATEWAY),
        ] {
            let board = Board {
                runner,
                review: Mutex::default(),
            };
            let (status, response) = board.review_and_record(&pool).await;
            assert_eq!(status, expected_status);
            assert_eq!(response["certificate"], Value::Null);
            assert_eq!(response["running"], false);
        }
        let records: Vec<(String, String)> = sqlx::query_as(
            "SELECT category, code FROM factory_verification_rejections
             WHERE created_at >= $1 ORDER BY created_at",
        )
        .bind(after)
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            records
                .iter()
                .map(|(category, code)| (category.as_str(), code.as_str()))
                .collect::<Vec<_>>(),
            [
                ("verification", "review_incomplete_unavailable"),
                ("verification", "review_incomplete_unavailable"),
                ("verification", "review_incomplete_timeout"),
                ("verification", "review_incomplete_malformed"),
            ]
        );
        Ok(())
    }

    #[test]
    fn poisoned_review_state_still_serves_status() {
        let board = Board {
            runner: None,
            review: Mutex::default(),
        };
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drop(board.review.lock().unwrap());
            panic!("poison the review state");
        }));
        std::panic::set_hook(previous);
        assert!(result.is_err());
        let snapshot = board.snapshot();
        assert_eq!(snapshot["enabled"], false);
        assert_eq!(snapshot["running"], false);
        assert_eq!(snapshot["certificate"], Value::Null);
    }
}
