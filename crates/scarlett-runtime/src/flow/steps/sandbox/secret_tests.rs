use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::flow::store::types::StepKey;
use crate::flow::steps::remote::{RemoteCommand, RemoteFailure, RemoteLauncher, RemoteOutcome};

struct Launcher(AtomicBool);

impl RemoteLauncher for Launcher {
    fn launch<'a>(&'a self, _command: RemoteCommand) -> Pin<Box<dyn Future<Output = Result<RemoteOutcome, RemoteFailure>> + Send + 'a>> {
        self.0.store(true, Ordering::SeqCst);
        Box::pin(async { Ok(RemoteOutcome { stdout: Vec::new(), stderr: Vec::new(), exit_code: Some(0) }) })
    }
}

#[tokio::test]
async fn missing_declared_secret_fails_before_command_launch() {
    let launcher = Arc::new(Launcher(AtomicBool::new(false)));
    let input = StepInput {
        key: StepKey { run_id: Uuid::new_v4(), execution: 0, firing: 0, attempt: 0 },
        job: Job { kind: "process".into(), node: "test".into(), config: json!({"command":"true", "secrets":["TOKEN"]}), inputs: Vec::new(), generation: 0, scope: 0, workspace: None, stage_id: None },
        claim_no: 1,
    };
    let result = Process::new(Some(launcher.clone())).run_with_environment(input, Signals::default(), &BTreeMap::new()).await;
    assert_eq!(result.status, Status::Failure);
    assert_eq!(result.message.as_deref(), Some("no secret named `TOKEN`"));
    assert!(!launcher.0.load(Ordering::SeqCst));
}
