//! Port of `sandbox/session-retirement.js` (`SessionRetirementCoordinator`): terminal and
//! destructive session cleanup (retire, work-item and project fan-out), stop, recreate and
//! reset of a session's sandbox.
//!
//! The coordinator owns only ordering and branch decisions. Everything it touches is behind
//! `RetirementHost`: the session rows, the held sandbox memo (keyed by row id), environment and
//! project teardown lookups (keyed by session id), the workspace cache and controller unload,
//! the provider identity calls, warnings and metrics. The host also owns the per-session lock,
//! the destroy timeout clock and the late-destroy warning a timed-out lifecycle destroy keeps
//! emitting.
//!
//! Store and provider calls are futures, as their JS counterparts are awaited. The host takes
//! `&self` so the fan-out can run its sessions concurrently, as `Promise.all` does: each
//! session's future holds only its own held entry, and the first error to surface in time is
//! the one reported.
//!
//! Errors crossing the host boundary are `String` messages. Sandbox faults carry the provider
//! status and code so the gone-VM rule (`Fault::is_gone`) applies exactly as in JS.

use std::future::Future;
use std::pin::Pin;
use std::task::Poll;

use serde_json::{Map, Value, json};

pub const DEFAULT_DESTROY_TIMEOUT_MS: u64 = 30_000;
pub const RETIRED_METRIC: &str = "mastra_factory_sandbox_retired_total";
pub const RECREATED_METRIC: &str = "mastra_factory_sandbox_recreated_total";

const NO_PROVIDER_MESSAGE: &str = "Timed out destroying the session sandbox, and no sandbox provider is configured to retry by identity.";
const BOUNDED_LIMIT: usize = 2000;
const BOUNDED_HEAD: usize = 200;
const BOUNDED_TAIL: usize = 1797;

/// A session row, as `sessions.getBySessionId` returns it.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// Row id: the key of the held sandbox memo and of identity `create` calls.
    pub id: String,
    /// Conversation session id: the key of environment teardowns, invalidate and unload.
    pub session_id: String,
    pub org_id: String,
    pub project_repository_id: Option<String>,
    pub sandbox_id: Option<String>,
    pub sandbox_workdir: Option<String>,
}

/// An environment teardown registered for a session, one per repository.
#[derive(Debug, Clone, PartialEq)]
pub struct EnvTeardown {
    pub slug: String,
    pub dir: String,
    pub command: String,
}

/// A provider or sandbox failure: the message plus the provider status and code.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: String,
}

impl Fault {
    /// `true` when the VM is already gone: 410, or a 404 the proxy marks `not_found` or leaves
    /// uncoded. A routing 404 with another code is not proof the VM is gone.
    pub fn is_gone(&self) -> bool {
        match self.status {
            Some(410) => true,
            Some(404) => self.code.as_deref().is_none_or(|code| code == "not_found"),
            _ => false,
        }
    }
}

/// How a bounded lifecycle destroy settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settle {
    Done,
    TimedOut,
}

/// A held sandbox with the working directory its session memo records.
#[derive(Debug)]
pub struct HeldEntry<S> {
    pub sandbox: S,
    pub workdir: Option<String>,
}

/// The sandbox operations retirement performs on a held instance.
pub trait HeldSandbox {
    /// `true` for a never-started instance, which `_destroy` silently ignores.
    fn is_pending(&self) -> bool;
    /// Runs one teardown command in `dir`, failing when the provider cannot execute commands.
    fn run_teardown(&mut self, dir: &str, command: &str)
    -> impl Future<Output = Result<(), Fault>>;
    /// The release stop: the lifecycle `_stop`.
    fn release_stop(&mut self) -> impl Future<Output = Result<(), Fault>>;
    /// The release destroy: the lifecycle `_destroy`.
    fn release_destroy(&mut self) -> impl Future<Output = Result<(), Fault>>;
    /// The provider `destroy`, used directly for pending and lifecycle-less instances.
    fn destroy_plain(&mut self) -> impl Future<Output = Result<(), Fault>>;
    fn has_lifecycle_destroy(&self) -> bool;
    /// The lifecycle `_destroy` bounded by `timeout_ms`.
    fn destroy_lifecycle(&mut self, timeout_ms: u64)
    -> impl Future<Output = Result<Settle, Fault>>;
    /// `true` when the instance has a lifecycle `_reset`.
    fn has_reset(&self) -> bool;
    /// The lifecycle `_reset` bounded by `timeout_ms`. Only called when `has_reset` is `true`.
    fn reset(&mut self, timeout_ms: u64) -> impl Future<Output = Result<(), Fault>>;
    fn mark_destroyed(&mut self);
}

/// The effects retirement needs from its host. Store and provider calls are futures; lookups
/// of in-process state are synchronous. Lookups and writes return `String` errors.
pub trait RetirementHost {
    type Held: HeldSandbox;

    fn session_by_id(&self, session_id: &str) -> impl Future<Output = Result<Option<Row>, String>>;
    fn sessions_by_project(
        &self,
        project_repository_id: &str,
    ) -> impl Future<Output = Result<Vec<Row>, String>>;
    /// The project repository's teardown command, `None` when it has none or is missing.
    fn project_teardown(
        &self,
        org_id: &str,
        project_repository_id: &str,
    ) -> impl Future<Output = Result<Option<String>, String>>;
    /// The session ids of a work item, `None` when the work item is missing.
    fn work_item_session_ids(
        &self,
        org_id: &str,
        work_item_id: &str,
    ) -> impl Future<Output = Result<Option<Vec<String>>, String>>;
    fn clear_session_references(
        &self,
        org_id: &str,
        session_id: &str,
    ) -> impl Future<Output = Result<(), String>>;
    fn delete_session(&self, row_id: &str) -> impl Future<Output = Result<(), String>>;
    fn set_sandbox(
        &self,
        row_id: &str,
        sandbox_id: Option<&str>,
        workdir: &str,
    ) -> impl Future<Output = Result<(), String>>;
    fn invalidate(&self, session_id: &str) -> impl Future<Output = Result<(), String>>;
    fn unload(&self, session_id: &str) -> impl Future<Output = Result<(), String>>;
    fn env_teardowns(&self, session_id: &str) -> Vec<EnvTeardown>;
    fn clear_failed_setup(&self, row_id: &str);
    /// Removes the row's memo entry and returns it, so the caller owns it until it puts it
    /// back or releases it.
    fn take_held(&self, row_id: &str) -> Option<HeldEntry<Self::Held>>;
    /// Stores an entry back under the row id it was taken from.
    fn put_held(&self, row_id: &str, entry: HeldEntry<Self::Held>);
    /// Removes the row's memo entry without returning it.
    fn evict_held(&self, row_id: &str);
    fn has_provider(&self) -> bool;
    /// Stops the VM by identity: a provider `create` for the row, then `stop`.
    fn identity_stop(&self, row: &Row) -> impl Future<Output = Result<(), Fault>>;
    /// Destroys the VM by identity: a provider `create` for the row, then `destroy`.
    fn identity_destroy(&self, row: &Row) -> impl Future<Output = Result<(), Fault>>;
    fn warn(&self, message: &str, details: Value);
    fn count(&self, name: &str, labels: Option<Value>);
}

/// The coordinator: ordering and branch rules over a `RetirementHost`.
#[derive(Debug, Clone, Copy)]
pub struct Retirement {
    destroy_timeout_ms: u64,
}

impl Default for Retirement {
    fn default() -> Self {
        Self::new(DEFAULT_DESTROY_TIMEOUT_MS)
    }
}

/// Truncates a warning detail to at most 2000 characters, keeping its head and tail.
pub fn bounded_error(detail: &str) -> String {
    let total = detail.chars().count();
    if total <= BOUNDED_LIMIT {
        return detail.to_owned();
    }
    let head: String = detail.chars().take(BOUNDED_HEAD).collect();
    let tail: String = detail.chars().skip(total - BOUNDED_TAIL).collect();
    format!("{head}...{tail}")
}

/// `Promise.all` over unit results: every future runs to completion, and the result is the
/// first error to surface in polling order, or `Ok` when none fails.
async fn join_all_first_error<F>(futures: Vec<F>) -> Result<(), String>
where
    F: Future<Output = Result<(), String>>,
{
    let mut pending: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut first_error = None;
    std::future::poll_fn(|cx| {
        pending.retain_mut(|future| match future.as_mut().poll(cx) {
            Poll::Ready(Err(error)) => {
                first_error.get_or_insert(error);
                false
            }
            Poll::Ready(Ok(())) => false,
            Poll::Pending => true,
        });
        if pending.is_empty() {
            Poll::Ready(first_error.take().map_or(Ok(()), Err))
        } else {
            Poll::Pending
        }
    })
    .await
}

fn row_details(row: &Row) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("orgId".into(), json!(row.org_id));
    map.insert("sessionId".into(), json!(row.session_id));
    map.insert(
        "projectRepositoryId".into(),
        json!(row.project_repository_id),
    );
    map
}

fn with_error(mut map: Map<String, Value>, error: &str) -> Value {
    map.insert("error".into(), json!(bounded_error(error)));
    Value::Object(map)
}

impl Retirement {
    pub fn new(destroy_timeout_ms: u64) -> Self {
        Self { destroy_timeout_ms }
    }

    /// Retires one session: teardown, release, then invalidate and unload. A deleted session
    /// also drops its work-item references when `with_work_items` is set, and its row.
    /// A released session is counted.
    pub async fn retire_session<H: RetirementHost>(
        &self,
        host: &H,
        org_id: &str,
        session_id: &str,
        delete_session: bool,
        with_work_items: bool,
    ) -> Result<(), String> {
        let Some(row) = host.session_by_id(session_id).await? else {
            return Ok(());
        };
        if row.org_id != org_id {
            return Ok(());
        }
        let released = self.teardown(host, &row, delete_session).await;
        self.invalidate(host, &row).await;
        self.unload(host, &row).await;
        if delete_session {
            if with_work_items {
                host.clear_session_references(org_id, session_id).await?;
            }
            host.delete_session(&row.id).await?;
        }
        if released {
            host.count(RETIRED_METRIC, None);
        }
        Ok(())
    }

    /// Retires every session of a work item, without deleting rows. The sessions run
    /// concurrently; every one runs to completion and the first error to surface is returned.
    pub async fn retire_work_item_sessions<H: RetirementHost>(
        &self,
        host: &H,
        org_id: &str,
        work_item_id: &str,
    ) -> Result<(), String> {
        let Some(ids) = host.work_item_session_ids(org_id, work_item_id).await? else {
            return Ok(());
        };
        let mut unique: Vec<String> = Vec::new();
        for id in ids {
            if !unique.contains(&id) {
                unique.push(id);
            }
        }
        self.retire_all(host, org_id, &unique, false, false).await
    }

    /// Retires and deletes every session of a project repository, concurrently.
    pub async fn retire_project_repository_sessions<H: RetirementHost>(
        &self,
        host: &H,
        org_id: &str,
        project_repository_id: &str,
        with_work_items: bool,
    ) -> Result<(), String> {
        let rows = host.sessions_by_project(project_repository_id).await?;
        let ids: Vec<String> = rows.into_iter().map(|row| row.session_id).collect();
        self.retire_all(host, org_id, &ids, true, with_work_items)
            .await
    }

    /// Stops a session's sandbox and keeps the row, its files and its work-item refs. A failing
    /// held stop is returned after invalidate and unload run.
    pub async fn stop_session_sandbox<H: RetirementHost>(
        &self,
        host: &H,
        org_id: &str,
        session_id: &str,
    ) -> Result<(), String> {
        let Some(row) = host.session_by_id(session_id).await? else {
            return Ok(());
        };
        if row.org_id != org_id {
            return Ok(());
        }
        let outcome = match host.take_held(&row.id) {
            Some(mut entry) => entry
                .sandbox
                .release_stop()
                .await
                .map_err(|fault| fault.message),
            None => {
                self.release_detached(host, &row, false).await;
                Ok(())
            }
        };
        self.invalidate(host, &row).await;
        self.unload(host, &row).await;
        outcome
    }

    /// Destroys the session's VM so its next message boots a fresh one; the row is kept.
    /// Returns `"not-found"` or `"recreated"`.
    pub async fn recreate_session_sandbox<H: RetirementHost>(
        &self,
        host: &H,
        org_id: &str,
        session_id: &str,
    ) -> Result<&'static str, String> {
        let Some(row) = host.session_by_id(session_id).await? else {
            return Ok("not-found");
        };
        if row.org_id != org_id {
            return Ok("not-found");
        }
        self.invalidate(host, &row).await;
        let entry = host.take_held(&row.id);
        self.destroy_for_recreate(host, &row, entry).await?;
        host.set_sandbox(&row.id, None, "").await?;
        host.evict_held(&row.id);
        self.invalidate(host, &row).await;
        host.count(RECREATED_METRIC, Some(json!({ "kind": "recreate" })));
        Ok("recreated")
    }

    /// Destroys the session's VM while keeping the held instance, stopped with no VM id, so
    /// the next command in the running session starts a fresh VM. Returns `"not-found"`,
    /// `"not-here"` or `"reset"`.
    pub async fn reset_session_sandbox<H: RetirementHost>(
        &self,
        host: &H,
        org_id: &str,
        session_id: &str,
    ) -> Result<&'static str, String> {
        let Some(row) = host.session_by_id(session_id).await? else {
            return Ok("not-found");
        };
        if row.org_id != org_id {
            return Ok("not-found");
        }
        let Some(outcome) = Self::reset_held(host, &row.id, self.destroy_timeout_ms).await else {
            return Ok("not-here");
        };
        outcome?;
        host.clear_failed_setup(&row.id);
        let latest = host
            .session_by_id(session_id)
            .await?
            .and_then(|latest| latest.sandbox_workdir);
        let workdir = latest.or(row.sandbox_workdir).unwrap_or_default();
        host.set_sandbox(&row.id, None, &workdir).await?;
        host.count(RECREATED_METRIC, Some(json!({ "kind": "reset" })));
        Ok("reset")
    }

    async fn retire_all<H: RetirementHost>(
        &self,
        host: &H,
        org_id: &str,
        session_ids: &[String],
        delete_session: bool,
        with_work_items: bool,
    ) -> Result<(), String> {
        let retirements: Vec<_> = session_ids
            .iter()
            .map(|session_id| {
                self.retire_session(host, org_id, session_id, delete_session, with_work_items)
            })
            .collect();
        join_all_first_error(retirements).await
    }

    /// Runs the teardown commands, then releases the sandbox. Returns `true` when released.
    async fn teardown<H: RetirementHost>(&self, host: &H, row: &Row, delete_session: bool) -> bool {
        let Some(mut entry) = host.take_held(&row.id) else {
            return self.release_detached(host, row, delete_session).await;
        };
        let env = host.env_teardowns(&row.session_id);
        if !env.is_empty() {
            for repo in &env {
                Self::run_env_teardown(host, row, &mut entry.sandbox, repo).await;
            }
            return self.release(host, row, entry, delete_session).await;
        }
        if let Some(command) = self.project_command(host, row).await {
            let HeldEntry { sandbox, workdir } = &mut entry;
            if let Some(dir) = workdir.as_deref().filter(|dir| !dir.is_empty()) {
                Self::run_project_teardown(host, row, sandbox, dir, &command).await;
            }
        }
        self.release(host, row, entry, delete_session).await
    }

    async fn run_env_teardown<H: RetirementHost>(
        host: &H,
        row: &Row,
        sandbox: &mut H::Held,
        repo: &EnvTeardown,
    ) {
        if let Err(fault) = sandbox.run_teardown(&repo.dir, &repo.command).await {
            let mut details = row_details(row);
            details.insert("repository".into(), json!(repo.slug));
            host.warn(
                "Factory teardown command failed",
                with_error(details, &fault.message),
            );
        }
    }

    async fn run_project_teardown<H: RetirementHost>(
        host: &H,
        row: &Row,
        sandbox: &mut H::Held,
        dir: &str,
        command: &str,
    ) {
        if let Err(fault) = sandbox.run_teardown(dir, command).await {
            host.warn(
                "Factory teardown command failed",
                with_error(row_details(row), &fault.message),
            );
        }
    }

    /// The project's teardown command, when the row has a repository. A failed lookup is
    /// warned and treated as no command.
    async fn project_command<H: RetirementHost>(&self, host: &H, row: &Row) -> Option<String> {
        let project_id = row.project_repository_id.as_deref()?;
        match host.project_teardown(&row.org_id, project_id).await {
            Ok(command) => command,
            Err(error) => {
                host.warn(
                    "Factory repository settings could not be loaded for session retirement",
                    with_error(row_details(row), &error),
                );
                None
            }
        }
    }

    /// Releases the held instance it was taken from: destroys or stops it. Returns `true`
    /// when the release succeeded; a failure is warned and the caller carries on.
    async fn release<H: RetirementHost>(
        &self,
        host: &H,
        row: &Row,
        mut entry: HeldEntry<H::Held>,
        delete_session: bool,
    ) -> bool {
        let outcome = if !delete_session {
            entry.sandbox.release_stop().await
        } else if entry.sandbox.is_pending() {
            entry.sandbox.destroy_plain().await
        } else {
            entry.sandbox.release_destroy().await
        };
        match outcome {
            Ok(()) => true,
            Err(fault) => {
                host.warn(
                    "Factory session sandbox release failed",
                    with_error(row_details(row), &fault.message),
                );
                false
            }
        }
    }

    /// Stops or destroys a sandbox this process never attached to, by identity. A session
    /// without a persisted sandbox id, or a host without a provider, has nothing to release.
    async fn release_detached<H: RetirementHost>(
        &self,
        host: &H,
        row: &Row,
        delete_session: bool,
    ) -> bool {
        if row.sandbox_id.is_none() || !host.has_provider() {
            return false;
        }
        let outcome = if delete_session {
            host.identity_destroy(row).await
        } else {
            host.identity_stop(row).await
        };
        let Err(fault) = outcome else {
            return true;
        };
        let verb = if delete_session { "destroy" } else { "stop" };
        host.warn(
            &format!("Factory detached session sandbox {verb} failed"),
            with_error(row_details(row), &fault.message),
        );
        false
    }

    async fn invalidate<H: RetirementHost>(&self, host: &H, row: &Row) {
        if let Err(error) = host.invalidate(&row.session_id).await {
            host.warn(
                "Factory session workspace cache invalidation failed",
                with_error(row_details(row), &error),
            );
        }
    }

    async fn unload<H: RetirementHost>(&self, host: &H, row: &Row) {
        if let Err(error) = host.unload(&row.session_id).await {
            host.warn(
                "Factory session unload failed",
                with_error(row_details(row), &error),
            );
        }
    }

    async fn reset_held<H: RetirementHost>(
        host: &H,
        row_id: &str,
        timeout_ms: u64,
    ) -> Option<Result<(), String>> {
        let mut entry = host.take_held(row_id)?;
        if !entry.sandbox.has_reset() {
            host.put_held(row_id, entry);
            return None;
        }
        let outcome = entry.sandbox.reset(timeout_ms).await;
        host.put_held(row_id, entry);
        Some(outcome.map_err(|fault| fault.message))
    }

    async fn destroy_for_recreate<H: RetirementHost>(
        &self,
        host: &H,
        row: &Row,
        entry: Option<HeldEntry<H::Held>>,
    ) -> Result<(), String> {
        let Some(mut entry) = entry else {
            return self.destroy_detached(host, row).await;
        };
        if !entry.sandbox.is_pending() && entry.sandbox.has_lifecycle_destroy() {
            self.destroy_lifecycle(host, row, &mut entry.sandbox)
                .await?;
        } else {
            Self::destroy_direct(&mut entry.sandbox).await?;
        }
        entry.sandbox.mark_destroyed();
        Ok(())
    }

    /// Runs the lifecycle destroy bounded by the timeout. On timeout, falls back to destroying
    /// by identity, which needs a provider.
    async fn destroy_lifecycle<H: RetirementHost>(
        &self,
        host: &H,
        row: &Row,
        sandbox: &mut H::Held,
    ) -> Result<(), String> {
        match sandbox.destroy_lifecycle(self.destroy_timeout_ms).await {
            Ok(Settle::Done) => Ok(()),
            Err(fault) if fault.is_gone() => Ok(()),
            Err(fault) => Err(fault.message),
            Ok(Settle::TimedOut) => {
                if !host.has_provider() {
                    return Err(NO_PROVIDER_MESSAGE.to_owned());
                }
                self.destroy_detached(host, row).await
            }
        }
    }

    async fn destroy_direct<S: HeldSandbox>(sandbox: &mut S) -> Result<(), String> {
        match sandbox.destroy_plain().await {
            Ok(()) => Ok(()),
            Err(fault) if fault.is_gone() => Ok(()),
            Err(fault) => Err(fault.message),
        }
    }

    async fn destroy_detached<H: RetirementHost>(&self, host: &H, row: &Row) -> Result<(), String> {
        if !host.has_provider() {
            return Ok(());
        }
        match host.identity_destroy(row).await {
            Ok(()) => Ok(()),
            Err(fault) if fault.is_gone() => Ok(()),
            Err(fault) => Err(fault.message),
        }
    }
}
