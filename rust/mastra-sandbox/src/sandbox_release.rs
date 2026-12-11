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
