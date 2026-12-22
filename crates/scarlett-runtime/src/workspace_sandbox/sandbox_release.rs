use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxStatus {
    Pending,
    Other,
}

impl SandboxStatus {
    pub fn from_wire(status: &str) -> Self {
        if status == "pending" {
            Self::Pending
        } else {
            Self::Other
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxFailure {
    pub message: String,
    pub status: Option<i64>,
    pub code: Option<String>,
}

impl fmt::Display for SandboxFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SandboxFailure {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleCallOutcome {
    Success,
    Failure(SandboxFailure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxIdentity {
    pub session_id: String,
    pub sandbox_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRef {
    pub id: String,
    pub sandbox_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseOptions {
    pub session_id: String,
    pub destroy: bool,
}

pub const DESTROY_NOT_A_FUNCTION: &str = "options.sandbox.create(...).destroy is not a function";
pub const STOP_NOT_A_FUNCTION: &str = "options.sandbox.create(...).stop is not a function";

pub trait SessionSandboxMemo {
    fn peek(&self, session_id: &str) -> Option<Arc<dyn SandboxLifecycle>>;
    fn evict(&mut self, session_id: &str);
}

pub trait SandboxLifecycle: fmt::Debug {
    fn status(&self) -> SandboxStatus;
    fn plain_destroy(&self) -> Option<LifecycleCallOutcome>;
    fn wrapped_destroy(&self) -> Option<LifecycleCallOutcome>;
    fn plain_stop(&self) -> Option<LifecycleCallOutcome>;
    fn wrapped_stop(&self) -> Option<LifecycleCallOutcome>;
}

pub trait SandboxProvider {
    fn create(&self, identity: &SandboxIdentity) -> Arc<dyn SandboxLifecycle>;
}

#[derive(Debug, Default)]
pub struct ProcessMemo {
    entries: HashMap<String, Arc<dyn SandboxLifecycle>>,
}

impl ProcessMemo {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn seed(&mut self, session_id: &str, sandbox: Arc<dyn SandboxLifecycle>) {
        self.entries.insert(session_id.to_owned(), sandbox);
    }
}

impl SessionSandboxMemo for ProcessMemo {
    fn peek(&self, session_id: &str) -> Option<Arc<dyn SandboxLifecycle>> {
        self.entries.get(session_id).cloned()
    }

    fn evict(&mut self, session_id: &str) {
        self.entries.remove(session_id);
    }
}

fn outcome_result(outcome: LifecycleCallOutcome) -> Result<(), SandboxFailure> {
    match outcome {
        LifecycleCallOutcome::Success => Ok(()),
        LifecycleCallOutcome::Failure(failure) => Err(failure),
    }
}

pub fn release_session_sandbox(
    memo: &mut dyn SessionSandboxMemo,
    options: &ReleaseOptions,
) -> Result<(), SandboxFailure> {
    let Some(entry) = memo.peek(&options.session_id) else {
        return Ok(());
    };
    memo.evict(&options.session_id);
    if options.destroy {
        if entry.status() == SandboxStatus::Pending
            && let Some(outcome) = entry.plain_destroy()
        {
            return outcome_result(outcome);
        }
        if let Some(outcome) = entry.wrapped_destroy() {
            return outcome_result(outcome);
        }
        if let Some(outcome) = entry.plain_destroy() {
            return outcome_result(outcome);
        }
        return Ok(());
    }
    if let Some(outcome) = entry.wrapped_stop() {
        return outcome_result(outcome);
    }
    if let Some(outcome) = entry.plain_stop() {
        return outcome_result(outcome);
    }
    Ok(())
}

pub fn reclaim_deleted_session_sandbox(
    memo: &mut dyn SessionSandboxMemo,
    session: &SessionRef,
) -> Result<(), SandboxFailure> {
    release_session_sandbox(
        memo,
        &ReleaseOptions {
            session_id: session.id.clone(),
            destroy: true,
        },
    )
}

pub fn destroy_detached_session_sandbox(
    provider: &dyn SandboxProvider,
    session: &SessionRef,
) -> Result<(), SandboxFailure> {
    let sandbox = provider.create(&SandboxIdentity {
        session_id: session.id.clone(),
        sandbox_id: session.sandbox_id.clone(),
    });
    match sandbox.plain_destroy() {
        Some(outcome) => outcome_result(outcome),
        None => Err(SandboxFailure {
            message: DESTROY_NOT_A_FUNCTION.to_owned(),
            status: None,
            code: None,
        }),
    }
}

pub fn stop_detached_session_sandbox(
    provider: &dyn SandboxProvider,
    session: &SessionRef,
) -> Result<(), SandboxFailure> {
    let sandbox = provider.create(&SandboxIdentity {
        session_id: session.id.clone(),
        sandbox_id: session.sandbox_id.clone(),
    });
    match sandbox.plain_stop() {
        Some(outcome) => outcome_result(outcome),
        None => Err(SandboxFailure {
            message: STOP_NOT_A_FUNCTION.to_owned(),
            status: None,
            code: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Debug, Default)]
    struct CallLog {
        calls: Vec<String>,
    }

    #[derive(Debug)]
    struct FakeSandbox {
        status: SandboxStatus,
        plain_destroy_outcome: Option<LifecycleCallOutcome>,
        wrapped_destroy_outcome: Option<LifecycleCallOutcome>,
        plain_stop_outcome: Option<LifecycleCallOutcome>,
        wrapped_stop_outcome: Option<LifecycleCallOutcome>,
        log: Arc<Mutex<CallLog>>,
    }

    impl FakeSandbox {
        fn record(
            &self,
            name: &str,
            outcome: &Option<LifecycleCallOutcome>,
        ) -> Option<LifecycleCallOutcome> {
            let outcome = outcome.clone()?;
            self.log
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .calls
                .push(name.to_owned());
            Some(outcome)
        }
    }

    impl SandboxLifecycle for FakeSandbox {
        fn status(&self) -> SandboxStatus {
            self.status
        }

        fn plain_destroy(&self) -> Option<LifecycleCallOutcome> {
            self.record("destroy", &self.plain_destroy_outcome)
        }

        fn wrapped_destroy(&self) -> Option<LifecycleCallOutcome> {
            self.record("_destroy", &self.wrapped_destroy_outcome)
        }

        fn plain_stop(&self) -> Option<LifecycleCallOutcome> {
            self.record("stop", &self.plain_stop_outcome)
        }

        fn wrapped_stop(&self) -> Option<LifecycleCallOutcome> {
            self.record("_stop", &self.wrapped_stop_outcome)
        }
    }

    fn seed_running_stop_ok(memo: &mut ProcessMemo, log: Arc<Mutex<CallLog>>) {
        memo.seed(
            "s1",
            Arc::new(FakeSandbox {
                status: SandboxStatus::Other,
                plain_destroy_outcome: None,
                wrapped_destroy_outcome: None,
                plain_stop_outcome: Some(LifecycleCallOutcome::Success),
                wrapped_stop_outcome: None,
                log,
            }),
        );
    }

    fn options(session_id: &str, destroy: bool) -> ReleaseOptions {
        ReleaseOptions {
            session_id: session_id.to_owned(),
            destroy,
        }
    }

    fn calls_of(log: &Arc<Mutex<CallLog>>) -> Vec<String> {
        log.lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .calls
            .clone()
    }

    // A duplicate release after a successful stop must be a silent no-op: the memo entry is gone,
    // so the second call cannot reach the lifecycle again.
    #[test]
    fn duplicate_release_after_stop_is_noop() {
        let log = Arc::new(Mutex::new(CallLog::default()));
        let mut memo = ProcessMemo::new();
        seed_running_stop_ok(&mut memo, Arc::clone(&log));

        assert_eq!(
            release_session_sandbox(&mut memo, &options("s1", false)),
            Ok(())
        );
        assert_eq!(
            release_session_sandbox(&mut memo, &options("s1", false)),
            Ok(())
        );

        assert_eq!(calls_of(&log), vec!["stop".to_owned()]);
        assert!(memo.peek("s1").is_none());
    }

    // The concrete deleted-session caller (reclaim_deleted_session_sandbox) evicts before destroy,
    // so a retry after a failed destroy reports success silently instead of re-destroying.
    #[test]
    fn duplicate_reclaim_after_failed_destroy_is_silent_success() {
        let log = Arc::new(Mutex::new(CallLog::default()));
        let mut memo = ProcessMemo::new();
        memo.seed(
            "s1",
            Arc::new(FakeSandbox {
                status: SandboxStatus::Other,
                plain_destroy_outcome: Some(LifecycleCallOutcome::Success),
                wrapped_destroy_outcome: Some(LifecycleCallOutcome::Failure(SandboxFailure {
                    message: "provider exploded".to_owned(),
                    status: Some(500),
                    code: None,
                })),
                plain_stop_outcome: None,
                wrapped_stop_outcome: None,
                log: Arc::clone(&log),
            }),
        );
        let session = SessionRef {
            id: "s1".to_owned(),
            sandbox_id: Some("sb-1".to_owned()),
        };

        assert_eq!(
            reclaim_deleted_session_sandbox(&mut memo, &session),
            Err(SandboxFailure {
                message: "provider exploded".to_owned(),
                status: Some(500),
                code: None,
            })
        );
        assert_eq!(reclaim_deleted_session_sandbox(&mut memo, &session), Ok(()));

        assert_eq!(calls_of(&log), vec!["_destroy".to_owned()]);
        assert!(memo.peek("s1").is_none());
    }
}
