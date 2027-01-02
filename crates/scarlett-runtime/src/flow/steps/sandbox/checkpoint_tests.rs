use super::{Signals, checkpoint_after_process, outcome};
use scarlett_flow::engine::Status;

#[tokio::test]
async fn checkpoint_failure_after_process_is_reported_as_uncertain() {
    let workspace = tempfile::tempdir().expect("workspace");
    let effect = workspace.path().join("result");
    std::fs::write(&effect, b"completed").expect("process effect");
    let signals = Signals::default();
    let result = checkpoint_after_process(
        &signals,
        async {
            crate::api_runs::git_materializer::checkpoint_local(
                workspace.path(),
                crate::api_runs::stage_checkpoints::StageAttempt {
                    run_id: uuid::Uuid::nil(), execution: 0, firing: 0, attempt: 0,
                },
            ).await.map(|_| ())
        },
    )
    .await;
    let reported = outcome(result.map(|()| unreachable!()));
    assert_eq!(reported.status, Status::Failure);
    assert_eq!(reported.class.as_deref(), Some("checkpoint"));
    assert_eq!(std::fs::read(effect).expect("effect survives"), b"completed");
}

#[tokio::test]
async fn cancellation_during_checkpoint_is_reported_as_uncertain() {
    for kill in [false, true] {
        let signals = Signals::default();
        if kill {
            signals.kill.cancel();
        } else {
            signals.cancel.cancel();
        }
        let result = checkpoint_after_process(&signals, std::future::pending::<Result<(), ()>>()).await;
        let reported = outcome(result.map(|()| unreachable!()));
        assert_eq!(reported.status, Status::Failure);
        assert_eq!(reported.class.as_deref(), Some("uncertain"));
    }
}

#[tokio::test]
async fn successful_checkpoint_allows_success() {
    let signals = Signals::default();
    assert_eq!(checkpoint_after_process(&signals, async { Ok::<(), ()>(()) }).await, Ok(()));
}
