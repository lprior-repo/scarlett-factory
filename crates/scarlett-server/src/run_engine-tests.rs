use super::*;

#[test]
fn funded_cloud_only_model_steps_are_refused_before_dispatch() {
    let policy = ServerPolicy {
        standard: StandardPolicy { model_cost: 1, approve_publish: false },
        model_refusal: ModelAvailability::CloudRequiresRunScope.refusal(),
    };
    let view = PolicyView { project: "approved-project".into(), approved: true, remaining: 100, capacity: 1 };
    let request = AdmitRequest {
        firing: Some(scarlett_flow::ids::FiringId::new(1)),
        attempt: 1,
        node: None,
        kind: Some("model".into()),
    };
    let Reply::Now { event: Event::Admitted { decision: Admission::Block(reason), .. }, reserve } =
        policy.admit(&view, &request) else { panic!("cloud-only model was not refused") };
    assert_eq!(reserve, 0);
    assert_eq!(reason, "cloud workflow models require per-run destination authorization");
}

#[test]
fn restarts_are_bounded_and_back_off() {
    assert_eq!(restart_delay(1, "db".into()), Ok(RESTART_BASE));
    assert_eq!(restart_delay(2, "db".into()), Ok(RESTART_BASE * 2));
    assert_eq!(restart_delay(3, "db".into()), Ok(RESTART_BASE * 4));
    assert_eq!(restart_delay(MAX_RESTARTS, "db".into()), Ok(RESTART_BASE * 16));
    assert_eq!(
        restart_delay(MAX_RESTARTS + 1, "db".into()),
        Err("db".to_owned())
    );
}

#[test]
fn refusal_depends_on_engine_status() {
    assert_eq!(refusal_for(Status::Running), None);
    assert_eq!(
        refusal_for(Status::Disabled),
        Some("durable run engine is disabled")
    );
    assert_eq!(
        refusal_for(Status::Stopped),
        Some("durable run engine is stopped")
    );
    assert_eq!(
        refusal_for(Status::Starting),
        Some("durable run engine is starting")
    );
    assert_eq!(
        refusal_for(Status::Failed),
        Some("durable run engine has failed")
    );
}

#[test]
fn failed_status_is_reported_as_unhealthy() {
    assert_eq!(Status::Failed.as_str(), "failed");
    assert_ne!(refusal_for(Status::Failed), refusal_for(Status::Stopped));
}

#[test]
fn healthy_running_resets_restart_budget() {
    assert_eq!(reset_after_healthy(3, true), 0);
    assert_eq!(reset_after_healthy(3, false), 3);
    assert_eq!(reset_after_healthy(0, true), 0);
}

#[test]
fn health_defaults_to_running_in_tests() {
    assert_eq!(refusal(), None);
    assert_eq!(status(), Status::Running);
}

#[tokio::test]
async fn engine_drain_propagates_supervisor_failure() {
    let engine = Engine {
        stop: CancellationToken::new(),
        thread: Some(std::thread::spawn(|| Err("worker lost".to_owned()))),
    };
    let error = drain(Some(engine)).await.expect_err("supervisor failed");
    assert_eq!(error.to_string(), "worker lost");
}

#[test]
fn startup_failure_cancels_engine() {
    let stop = CancellationToken::new();
    drop(Engine { stop: stop.clone(), thread: None });
    assert!(stop.is_cancelled());
}

#[tokio::test]
async fn cancelled_engine_drains_child_errors_instead_of_reporting_clean_exit() {
    let stop = CancellationToken::new();
    let mut children = JoinSet::new();
    children.spawn(async { Err("heartbeat failed".to_owned()) });
    stop.cancel();
    assert_eq!(run_children(&mut children, &stop).await, Ok(()));
    assert_eq!(drain_children(&mut children).await, Err("heartbeat failed".to_owned()));
}
