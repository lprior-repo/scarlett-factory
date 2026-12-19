//! Local, read-only verification of the configured Verified Factory workspace.
//! No command arguments, source paths or credentials come from the HTTP client.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use scarlett_core::lease::LeasePool;
use serde_json::{Value, json};

use super::{Original, native_json};

struct Runner {
    binary: PathBuf,
    workspace: PathBuf,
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
        .then_some(Self { binary, workspace })
    }

    async fn run(&self) -> Result<Value, &'static str> {
        let mut command = tokio::process::Command::new(&self.binary);
        command
            .current_dir(&self.workspace)
            .arg("--review-only")
            .env_clear()
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(30), command.output())
            .await
            .map_err(|_| "Review timed out")?
            .map_err(|_| "Could not start the verification CLI")?;
        // A completed review that rejects the workspace exits with status 1.
        certificate(&output.stdout, output.status.code())
    }
}

fn certificate(bytes: &[u8], exit: Option<i32>) -> Result<Value, &'static str> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid review output")?;
    let roles = [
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
    let verdicts = value["verdicts"]
        .as_array()
        .ok_or("Incomplete or inconsistent review certificate")?;
    let unique_roles: std::collections::HashSet<_> = verdicts
        .iter()
        .filter_map(|verdict| verdict["reviewer"].as_str())
        .collect();
    let approved = value["approved"].as_bool();
    let shape_valid = value["issued_by"] == "ReleaseQuorumJudge"
        && value["reviewers_total"] == 9
        && verdicts.len() == 9
        && unique_roles.len() == 9
        && roles.iter().all(|role| unique_roles.contains(role));
    let approval_consistent = match (approved, exit) {
        (Some(true), Some(0)) => {
            verdicts.iter().all(|v| v["approved"] == true)
                && value["critical_count"] == 0
                && value["high_count"] == 0
        }
        (Some(false), Some(1)) => verdicts.iter().all(|v| v["approved"].is_boolean()),
        _ => false,
    };
    if !shape_valid || !approval_consistent {
        return Err("Incomplete or inconsistent review certificate");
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
    fn snapshot(&self) -> Value {
        self.describe(&self.review.lock().unwrap())
    }

    fn describe(&self, state: &Review) -> Value {
        json!({
            "enabled": self.runner.is_some(),
            "running": state.lease.owner().is_some(),
            "certificate": state.certificate,
            "error": state.error,
        })
    }

    async fn review(&self) -> (StatusCode, Value) {
        let Some(runner) = &self.runner else {
            return (StatusCode::SERVICE_UNAVAILABLE, self.snapshot());
        };
        {
            let mut state = self.review.lock().unwrap();
            if state.lease.acquire(0).is_err() {
                return (StatusCode::CONFLICT, self.describe(&state));
            }
            state.certificate = None;
            state.error = None;
        }
        let result = runner.run().await;
        let mut state = self.review.lock().unwrap();
        state.lease.release(0).expect("review owns the only lease");
        let status = match result {
            Ok(value) => {
                state.certificate = Some(value);
                StatusCode::OK
            }
            Err(error) => {
                state.error = Some(error);
                StatusCode::BAD_GATEWAY
            }
        };
        // Another request may acquire the lease as soon as this lock is released.
        (status, self.describe(&state))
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
        let result = job.review().await;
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

    #[test]
    fn rejected_reviews_are_distinct_from_cli_errors() {
        let reviewers = [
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
        let mut cert = json!({"issued_by":"ReleaseQuorumJudge","reviewers_total":9,
            "critical_count":1,"high_count":0,
            "verdicts":reviewers.iter().enumerate().map(|(i, role)| json!({"reviewer":role,"approved":i != 0})).collect::<Vec<_>>(), "approved":false});
        let bytes = serde_json::to_vec(&cert).unwrap();
        assert_eq!(certificate(&bytes, Some(1)), Ok(cert.clone()));
        assert!(certificate(&bytes, Some(0)).is_err());
        assert!(certificate(b"{}", Some(1)).is_err());
        cert["verdicts"][1]["reviewer"] = cert["verdicts"][0]["reviewer"].clone();
        assert!(certificate(&serde_json::to_vec(&cert).unwrap(), Some(1)).is_err());
        cert["verdicts"][1]["reviewer"] = json!(reviewers[1]);
        cert["approved"] = json!(true);
        cert["critical_count"] = json!(0);
        cert["verdicts"][0]["approved"] = json!(false);
        assert!(certificate(&serde_json::to_vec(&cert).unwrap(), Some(0)).is_err());
        cert["verdicts"] = json!([]);
        assert!(certificate(&serde_json::to_vec(&cert).unwrap(), Some(1)).is_err());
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
        });
        board.review.get_mut().unwrap().lease.acquire(0).unwrap();
        assert_eq!(board.review().await.0, StatusCode::CONFLICT);
        board.review.get_mut().unwrap().lease.release(0).unwrap();
        assert_eq!(board.review().await.0, StatusCode::BAD_GATEWAY);
        assert_eq!(board.snapshot()["running"], false);
        assert!(board.snapshot()["error"].is_string());
    }
}
