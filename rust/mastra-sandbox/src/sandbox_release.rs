//! Port of `integrations/github/sandbox-release.js`: releasing (stopping or
//! destroying) the sandbox a session holds in this process, reclaiming the
//! sandbox of a just-deleted session, and the detached destroy/stop that tear
//! down a session's VM by identity from a process that never started it.
//!
//! The original reads the process-global session memo (`peekSessionSandbox` /
//! `evictSessionSandbox` in `sandbox/session-sandbox.js`) and calls the sandbox's
//! lifecycle methods directly. Here the memo is a host trait and the sandbox is a
//! narrow [`SandboxLifecycle`], so the release runs against a fake or a real
//! provider without touching or stopping any real host sandbox.
//!
//! The memo here stores the session's *live* sandbox, unlike the spec-memoized
//! `factory_live_sessions::session_sandbox::SessionSandboxes`; the release needs
//! the sandbox's status and lifecycle methods, which the spec memo does not carry.
//!
//! The detached paths call `provider.create(identity, {}).destroy()` / `.stop()`
//! unconditionally. `getRepositoryAccess` is always `void 0` and the options
//! object is always `{}` at these call sites, so only the session-varying
//! identity fields are modeled. A created sandbox missing the called method
//! raises the same V8 `TypeError` the original would, surfaced as a
//! [`SandboxFailure`].

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// The lifecycle status the release path branches on. The original compares
/// `sandbox.status === "pending"`; every other status behaves identically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxStatus {
    /// The sandbox was never provisioned: the only status the release special-cases.
    Pending,
    /// Any other status the provider reports.
    Other,
}

impl SandboxStatus {
    /// The status a provider sandbox reports on the wire. Only the exact
    /// `"pending"` is the pending branch; anything else is [`SandboxStatus::Other`].
    pub fn from_wire(status: &str) -> Self {
        if status == "pending" {
            Self::Pending
        } else {
            Self::Other
        }
    }
}

/// A provider error the original caught: the thrown value's `message` plus its
/// optional `status` and `code`. A V8 `TypeError` carries only a message.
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

/// The outcome of one lifecycle call on a memoized or freshly created sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleCallOutcome {
    /// The call resolved.
    Success,
    /// The call threw the provider error.
    Failure(SandboxFailure),
}

/// The identity a detached destroy/stop builds for `provider.create`. The
/// original always passes `getRepositoryAccess: void 0` and an empty options
/// object, so only the session-varying fields are modeled; `session.sandboxId
/// ?? void 0` becomes `None` when the session has no sandbox id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxIdentity {
    pub session_id: String,
    pub sandbox_id: Option<String>,
}

/// A session reference the reclaim and detached paths take: `session.id` and
/// `session.sandboxId ?? void 0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRef {
    pub id: String,
    pub sandbox_id: Option<String>,
}

/// The release options: the session id to release and whether to destroy
/// (`true`) or stop (`false`) its sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseOptions {
    pub session_id: String,
    pub destroy: bool,
}

/// The V8 `TypeError` message the original raises when a detached-created
/// sandbox is missing the method the call site invokes unconditionally.
pub const DESTROY_NOT_A_FUNCTION: &str = "options.sandbox.create(...).destroy is not a function";
/// [`DESTROY_NOT_A_FUNCTION`] for the detached stop path.
pub const STOP_NOT_A_FUNCTION: &str = "options.sandbox.create(...).stop is not a function";

/// The per-process memo of session sandboxes the release reads and drops.
/// `peek` returns the memoized sandbox (the original `peekSessionSandbox`);
/// `evict` drops it (the original `evictSessionSandbox`). The original evicts
/// *before* any lifecycle call, so a failing destroy/stop still leaves the memo
/// empty.
pub trait SessionSandboxMemo {
    /// The session's memoized sandbox, cloneable out so the entry survives the
    /// subsequent `evict`.
    fn peek(&self, session_id: &str) -> Option<Arc<dyn SandboxLifecycle>>;
    /// Drop the session's memoized sandbox.
    fn evict(&mut self, session_id: &str);
}

/// The lifecycle surface of a sandbox the release drives: its status plus the
/// plain provider calls (`destroy`, `stop`) and the lifecycle wrappers
/// (`_destroy`, `_stop`). Each call method returns `None` when the sandbox does
/// not have that method — the original's `?.` and truthiness checks skip it —
/// and `Some(outcome)` when it does, having run it.
pub trait SandboxLifecycle: fmt::Debug {
    /// The sandbox's status, as the original reads `sandbox.status`.
    fn status(&self) -> SandboxStatus;
    /// The plain `destroy()` provider call.
    fn plain_destroy(&self) -> Option<LifecycleCallOutcome>;
    /// The `_destroy()` lifecycle wrapper, which skips sandboxes this instance
    /// never started.
    fn wrapped_destroy(&self) -> Option<LifecycleCallOutcome>;
    /// The plain `stop()` provider call.
    fn plain_stop(&self) -> Option<LifecycleCallOutcome>;
    /// The `_stop()` lifecycle wrapper.
    fn wrapped_stop(&self) -> Option<LifecycleCallOutcome>;
}

/// The provider a detached destroy/stop constructs its sandbox from. `create` is
/// the original's `provider.create(identity, {})`: cheap and side-effect-free by
/// contract, returning the sandbox whose plain `destroy`/`stop` is then called.
pub trait SandboxProvider {
    /// Construct the provider sandbox for `identity`.
    fn create(&self, identity: &SandboxIdentity) -> Arc<dyn SandboxLifecycle>;
}

/// The process memo as the original keeps it: a map from session id to the
/// session's sandbox. The host seeds it (`seed`, mirroring the original's
/// `getSessionSandbox` on first construction); `peek`/`evict` follow the
/// original's `peekSessionSandbox` / `evictSessionSandbox`.
#[derive(Debug, Default)]
pub struct ProcessMemo {
    entries: HashMap<String, Arc<dyn SandboxLifecycle>>,
}

impl ProcessMemo {
    pub fn new() -> Self {
        Self::default()
    }

    /// Memoize `sandbox` under `session_id`, as the original's `getSessionSandbox`
    /// does on first construction.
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

/// Turn one lifecycle call outcome into the release result: a resolved call is
/// `Ok`, a thrown provider error is `Err`.
fn outcome_result(outcome: LifecycleCallOutcome) -> Result<(), SandboxFailure> {
    match outcome {
        LifecycleCallOutcome::Success => Ok(()),
        LifecycleCallOutcome::Failure(failure) => Err(failure),
    }
}

/// Stop or destroy the sandbox a session holds in this process, dropping it from
/// the per-process memo first so later opens construct fresh. The original
/// evicts before any lifecycle call, so a failure still leaves the memo empty.
///
/// With `destroy`, a `pending` sandbox that has a plain `destroy` is destroyed by
/// that call; otherwise the `_destroy` wrapper wins over plain `destroy`. Without
/// `destroy`, the `_stop` wrapper wins over plain `stop`. A sandbox missing every
/// called method is a no-op, matching the original's optional chaining. A session
/// with no memo entry is a no-op.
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

/// Tear down the sandbox a just-deleted user session was holding. The row is
/// already gone, so the VM is destroyed rather than stopped — nothing will ever
/// resolve this session id again. Equivalent to [`release_session_sandbox`] with
/// `destroy: true` on the session's id.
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

/// Destroy a session's VM by identity from a process that holds no instance of
/// it. Constructs the provider sandbox (cheap, side-effect-free by contract) and
/// calls its plain `destroy()` — never `start()` and never the `_destroy`
/// lifecycle wrapper, which skips sandboxes this instance never started.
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

/// Stop a session's VM by identity from a process that holds no instance of it,
/// keeping its files for the next start. Like the detached destroy it calls the
/// provider's plain `stop()`, never the `_stop` lifecycle wrapper: E2B pauses the
/// VM it finds by identity, Docker stops the container named after it, and
/// providers with nothing to stop from outside (Platform, local) return.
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
