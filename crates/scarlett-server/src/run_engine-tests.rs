use super::*;

#[test]
fn restarts_are_bounded_and_back_off() {
    assert_eq!(restart_delay(1, "db".into()), Ok(RESTART_BASE));
    assert_eq!(restart_delay(2, "db".into()), Ok(RESTART_BASE * 2));
    assert_eq!(restart_delay(3, "db".into()), Ok(RESTART_BASE * 4));
    assert_eq!(restart_delay(MAX_RESTARTS, "db".into()), Ok(RESTART_MAX));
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
