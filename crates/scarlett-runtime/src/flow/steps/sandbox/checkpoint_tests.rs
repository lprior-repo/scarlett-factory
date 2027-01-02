use super::{Signals, checkpoint_after_process, outcome};
use scarlett_flow::engine::Status;

#[tokio::test]
async fn partial_run_identity_reaches_command_and_checkpoint_commits() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;
    crate::sandbox::bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
    let root = tempfile::tempdir()?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    crate::api_runs::git_materializer::initialize_empty(root.path()).await?;
    let identity = serde_json::from_value(serde_json::json!({"name":"Run O'Author"}))?;
    let settings = crate::api_runs::run_settings::RunSettings {
        dry_run: false, referenced: false, environment: serde_json::Value::Null,
        mcp_servers: Vec::new(), git_identity: Some(identity),
    };
    let environment = settings.environment_variables()?;
    let job = super::Job {
        kind: "process".into(), node: "test".into(),
        config: serde_json::json!({"command":"git commit --allow-empty -qm command"}),
        inputs: Vec::new(), generation: 0, scope: 0,
        workspace: root.path().to_str().map(str::to_owned), stage_id: None,
    };
    let stage = crate::api_runs::stage_checkpoints::StageAttempt {
        run_id: uuid::Uuid::new_v4(), execution: 0, firing: 1, attempt: 1,
    };
    let output = super::process_stage(&job, &Signals::default(), &environment, Some(stage)).await?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let output = std::process::Command::new("git").current_dir(root.path())
        .args(["log", "-2", "--format=%an|%ae|%cn|%ce"]).output()?;
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout)?,
        "Run O'Author|workflow@scarlett.invalid|Run O'Author|workflow@scarlett.invalid\nRun O'Author|workflow@scarlett.invalid|Run O'Author|workflow@scarlett.invalid\n");
    Ok(())
}

#[tokio::test]
async fn parallel_stages_checkpoint_shared_workspace_in_turn() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::unix::fs::PermissionsExt;
    use std::collections::BTreeMap;
    crate::sandbox::bwrap::ensure_isolated_root().map_err(std::io::Error::other)?;
    let root = tempfile::tempdir()?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    crate::api_runs::git_materializer::initialize_empty(root.path()).await?;
    let first = crate::api_runs::stage_checkpoints::StageAttempt {
        run_id: uuid::Uuid::new_v4(), execution: 0, firing: 1, attempt: 1,
    };
    let second = crate::api_runs::stage_checkpoints::StageAttempt { firing: 2, ..first };
    let job = |command| super::Job {
        kind: "process".into(), node: "test".into(), config: serde_json::json!({"command":command}),
        inputs: Vec::new(), generation: 0, scope: 0,
        workspace: root.path().to_str().map(str::to_owned), stage_id: None,
    };
    let one = job("printf one > one.txt");
    let two = job("printf two > two.txt");
    let signals = Signals::default();
    let environment = BTreeMap::new();
    let (a, b) = tokio::join!(
        super::process_stage(&one, &signals, &environment, Some(first)),
        super::process_stage(&two, &signals, &environment, Some(second)),
    );
    assert!(a?.status.success());
    assert!(b?.status.success());
    let a = crate::api_runs::git_materializer::find_checkpoint(root.path(), first).await?.ok_or("first checkpoint missing")?;
    let b = crate::api_runs::git_materializer::find_checkpoint(root.path(), second).await?.ok_or("second checkpoint missing")?;
    let (early, late) = if a.1 == b.0 { (a, b) } else { (b, a) };
    assert_eq!(early.1, late.0);
    for file in ["one.txt", "two.txt"] {
        let output = std::process::Command::new("git").current_dir(root.path())
            .args(["cat-file", "-e", &format!("{}:{file}", late.1)]).output()?;
        assert!(output.status.success());
    }
    let diff = |parent: &str, sha: &str| std::process::Command::new("git")
        .current_dir(root.path()).args(["diff", "--name-only", parent, sha]).output();
    let first_diff = diff(&early.0, &early.1)?;
    let second_diff = diff(&late.0, &late.1)?;
    assert!(first_diff.status.success() && second_diff.status.success());
    assert!(matches!(first_diff.stdout.as_slice(), b"one.txt\n" | b"two.txt\n"));
    assert!(matches!(second_diff.stdout.as_slice(), b"one.txt\n" | b"two.txt\n"));
    assert_ne!(first_diff.stdout, second_diff.stdout);
    Ok(())
}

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
                None,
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
