#![forbid(unsafe_code)]

use super::ProjectReads;
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
#[path = "factory-agent-thread-handoff.rs"]
mod handoff;
#[path = "factory-agent-thread-lease.rs"]
pub(crate) mod lease;
pub(super) use handoff::{RunTarget, ThreadRunError, ThreadWorkAdmission};
#[path = "factory-agent-thread-inbox.rs"]
mod inbox;
pub(super) use inbox::{
    ControllerAdmission, FollowUp, active_thread_run, deliver_active_signal,
    queue_controller_signal,
};
pub(super) use inbox::{active_thread_run_scoped, deliver_active_signal_scoped};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ThreadKey {
    storage_instance: usize,
    agent_id: String,
    resource_id: Option<String>,
    thread_id: String,
    standalone: bool,
    tenant: Option<RunTenant>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct RunTenant {
    org_id: String,
    project_id: uuid::Uuid,
}

impl RunTenant {
    pub(super) fn new(scope: &scarlett_runtime::pg::memory_api::MemoryScope) -> Self {
        Self {
            org_id: scope.org_id().to_owned(),
            project_id: scope.project_id(),
        }
    }

    fn matches(&self, other: Option<&Self>) -> bool {
        other == Some(self)
    }
}

impl ThreadKey {
    fn new(
        storage_instance: usize,
        agent_id: &str,
        resource_id: Option<&str>,
        thread_id: &str,
    ) -> Self {
        Self {
            storage_instance,
            agent_id: agent_id.to_owned(),
            resource_id: resource_id
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            thread_id: thread_id.to_owned(),
            standalone: false,
            tenant: None,
        }
    }

    fn scoped(
        storage_instance: usize,
        agent_id: &str,
        resource_id: Option<&str>,
        thread_id: &str,
        tenant: &RunTenant,
    ) -> Self {
        let mut key = Self::new(storage_instance, agent_id, resource_id, thread_id);
        key.tenant = Some(tenant.clone());
        key
    }

    fn standalone_run(storage_instance: usize, agent_id: &str, run_id: &str) -> Self {
        Self {
            storage_instance,
            agent_id: agent_id.to_owned(),
            resource_id: None,
            thread_id: run_id.to_owned(),
            standalone: true,
            tenant: None,
        }
    }

    fn scoped_standalone_run(
        storage_instance: usize,
        agent_id: &str,
        run_id: &str,
        tenant: &RunTenant,
    ) -> Self {
        let mut key = Self::standalone_run(storage_instance, agent_id, run_id);
        key.tenant = Some(tenant.clone());
        key
    }
}

pub(super) struct ThreadChannel {
    pub(super) active_run: Option<ActiveRun>,
    pub(super) deleting: bool,
    pub(super) next_ticket: u64,
    pub(super) idle_pending: VecDeque<inbox::FollowUp>,
    deferred: VecDeque<handoff::DeferredThreadWork>,
}

pub(super) struct ActiveRun {
    inbox: inbox::Inbox,
    pub(super) run_id: String,
    pub(super) model: String,
    pub(super) epoch: u64,
    pub(super) ticket: Option<u64>,
    pub(super) cancel: tokio::sync::watch::Sender<bool>,
    pub(super) acknowledged: tokio::sync::watch::Receiver<bool>,
}

impl ThreadChannel {
    fn new() -> Self {
        Self {
            active_run: None,
            deleting: false,
            next_ticket: 1,
            idle_pending: VecDeque::new(),
            deferred: VecDeque::new(),
        }
    }
}

static THREAD_HUB: OnceLock<Mutex<HashMap<ThreadKey, ThreadChannel>>> = OnceLock::new();

fn hub() -> &'static Mutex<HashMap<ThreadKey, ThreadChannel>> {
    THREAD_HUB.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
fn active_run_id_for(key: &ThreadKey) -> Option<String> {
    let guard = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.get(key).and_then(|channel| {
        channel
            .active_run
            .as_ref()
            .map(|active| active.run_id.clone())
    })
}

fn prune_if_idle(map: &mut HashMap<ThreadKey, ThreadChannel>, key: &ThreadKey) {
    let is_idle = map.get(key).is_some_and(|channel| {
        !channel.deleting && channel.active_run.is_none() && channel.deferred.is_empty()
    });
    if is_idle {
        map.remove(key);
    }
}

pub(super) struct ThreadRunGuard {
    key: ThreadKey,
    run_id: String,
    epoch: u64,
    cancellation: tokio::sync::watch::Receiver<bool>,
    acknowledged: tokio::sync::watch::Sender<bool>,
    finished: bool,
}

impl ThreadRunGuard {
    pub(super) fn scope(&self) -> Option<(&str, &str)> {
        if self.key.standalone {
            return None;
        }
        Some((self.key.resource_id.as_deref()?, &self.key.thread_id))
    }

    pub(super) fn finish(mut self, status: &'static str) {
        self.complete(status);
    }

    fn complete(&mut self, status: &'static str) {
        if self.finished {
            return;
        }
        self.finished = true;
        handoff::complete(&self.key, &self.run_id, self.epoch);
        if status == "aborted" && *self.cancellation.borrow() {
            self.acknowledged.send_replace(true);
        }
    }

    pub(super) fn cancelled(&self) -> impl std::future::Future<Output = ()> + use<> {
        let mut rx = self.cancellation.clone();
        async move {
            if rx.wait_for(|cancelled| *cancelled).await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }
}

impl Drop for ThreadRunGuard {
    fn drop(&mut self) {
        self.complete("aborted");
    }
}

pub(super) fn storage_instance_id(storage: &ProjectReads) -> usize {
    let instance = std::sync::Arc::as_ptr(&storage.sessions) as usize;
    lease::register_pool(instance, &storage.pool);
    instance
}

pub(super) fn thread_is_deleting(storage: &ProjectReads, resource: &str, thread: &str) -> bool {
    let key = ThreadKey::new(storage_instance_id(storage), "code", Some(resource), thread);
    hub()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&key)
        .is_some_and(|channel| channel.deleting)
}

pub(super) struct ThreadDeleteGuard(ThreadKey);

impl ThreadDeleteGuard {
    pub(super) fn acquire(storage: &ProjectReads, resource: &str, thread: &str) -> Option<Self> {
        let key = ThreadKey::new(storage_instance_id(storage), "code", Some(resource), thread);
        let mut channels = hub().lock().unwrap_or_else(|error| error.into_inner());
        let channel = channels
            .entry(key.clone())
            .or_insert_with(ThreadChannel::new);
        if channel.deleting {
            return None;
        }
        channel.deleting = true;
        Some(Self(key))
    }

    pub(super) async fn wait_for_release(&self) {
        let cancellation = hub()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&self.0)
            .and_then(|channel| channel.active_run.as_ref())
            .map(|active| active.cancel.subscribe());
        if let Some(mut cancellation) = cancellation {
            while cancellation.changed().await.is_ok() {}
        }
    }
}

impl Drop for ThreadDeleteGuard {
    fn drop(&mut self) {
        let mut channels = hub().lock().unwrap_or_else(|error| error.into_inner());
        if let Some(channel) = channels.get_mut(&self.0) {
            channel.deleting = false;
            if channel.active_run.is_none() {
                handoff::grant_next(channel, &self.0);
            }
        }
        prune_if_idle(&mut channels, &self.0);
    }
}

pub(super) async fn abort_thread(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    expected_run_id: Option<&str>,
    clear_pending: bool,
) -> Result<bool, ThreadRunError> {
    let local = handoff::abort_thread(
        storage_instance,
        agent_id,
        resource_id,
        thread_id,
        expected_run_id,
        clear_pending,
        None,
    )
    .await;
    if let Some(pool) = lease::pool_for(storage_instance)
        && let Err(error) = lease::request_abort(
            &pool,
            agent_id,
            resource_id,
            thread_id,
            expected_run_id,
        )
        .await
    {
        tracing::warn!(%error, "Could not flag remote thread lease for abort");
    }
    local
}
pub(super) async fn abort_thread_scoped(
    storage_instance: usize,
    scope: (&str, uuid::Uuid),
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    expected_run_id: Option<&str>,
    clear_pending: bool,
) -> Result<bool, ThreadRunError> {
    let tenant = RunTenant {
        org_id: scope.0.to_owned(),
        project_id: scope.1,
    };
    let local = handoff::abort_thread(
        storage_instance,
        agent_id,
        resource_id,
        thread_id,
        expected_run_id,
        clear_pending,
        Some(&tenant),
    )
    .await;
    if let Some(pool) = lease::pool_for(storage_instance)
        && let Err(error) = lease::request_abort_scoped(
            &pool,
            scope,
            agent_id,
            resource_id,
            thread_id,
            expected_run_id,
        )
        .await
    {
        tracing::warn!(%error, "Could not flag remote thread lease for abort");
    }
    local
}

pub(super) fn begin_standalone_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
    model: &str,
) -> Result<ThreadRunGuard, ThreadRunError> {
    handoff::begin_thread_run(
        storage_instance,
        agent_id,
        None,
        run_id,
        run_id,
        model,
        true,
        false,
        None,
    )
}

pub(super) fn begin_scoped_standalone_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
    model: &str,
    scope: &scarlett_runtime::pg::memory_api::MemoryScope,
) -> Result<ThreadRunGuard, ThreadRunError> {
    let tenant = RunTenant::new(scope);
    handoff::begin_thread_run(
        storage_instance,
        agent_id,
        None,
        run_id,
        run_id,
        model,
        true,
        false,
        Some(&tenant),
    )
}

pub(super) fn begin_thread_run(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
    model: &str,
) -> Result<ThreadRunGuard, ThreadRunError> {
    handoff::begin_thread_run(
        storage_instance,
        agent_id,
        resource_id,
        thread_id,
        run_id,
        model,
        false,
        false,
        None,
    )
}

pub(super) fn begin_scoped_thread_run(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
    model: &str,
    scope: &scarlett_runtime::pg::memory_api::MemoryScope,
) -> Result<ThreadRunGuard, ThreadRunError> {
    let tenant = RunTenant::new(scope);
    handoff::begin_thread_run(
        storage_instance,
        agent_id,
        resource_id,
        thread_id,
        run_id,
        model,
        false,
        false,
        Some(&tenant),
    )
}

pub(super) fn begin_controller_signal_run(
    storage_instance: usize,
    resource_id: &str,
    thread_id: &str,
    run_id: &str,
    model: &str,
) -> Result<ThreadRunGuard, ThreadRunError> {
    handoff::begin_thread_run(
        storage_instance,
        "code",
        Some(resource_id),
        thread_id,
        run_id,
        model,
        false,
        true,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn reserve_thread_work(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    new_run_id: &str,
    active_run_id_filter: Option<&str>,
    model: Option<&str>,
    signal_id: &str,
) -> Result<ThreadWorkAdmission, ThreadRunError> {
    handoff::reserve_thread_work(
        storage_instance,
        agent_id,
        resource_id,
        thread_id,
        new_run_id,
        active_run_id_filter,
        model,
        signal_id,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn reserve_scoped_thread_work(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    new_run_id: &str,
    active_run_id_filter: Option<&str>,
    model: Option<&str>,
    signal_id: &str,
    scope: &scarlett_runtime::pg::memory_api::MemoryScope,
) -> Result<ThreadWorkAdmission, ThreadRunError> {
    let tenant = RunTenant::new(scope);
    handoff::reserve_thread_work(
        storage_instance,
        agent_id,
        resource_id,
        thread_id,
        new_run_id,
        active_run_id_filter,
        model,
        signal_id,
        Some(&tenant),
    )
}

pub(super) async fn abort_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
    org_id: &str,
    project_id: uuid::Uuid,
) -> Result<Option<bool>, ThreadRunError> {
    abort_run_scoped(
        storage_instance,
        (org_id, project_id),
        agent_id,
        run_id,
    )
    .await
}

pub(super) async fn abort_run_scoped(
    storage_instance: usize,
    scope: (&str, uuid::Uuid),
    agent_id: &str,
    run_id: &str,
) -> Result<Option<bool>, ThreadRunError> {
    let tenant = RunTenant {
        org_id: scope.0.to_owned(),
        project_id: scope.1,
    };
    let local = handoff::abort_run(storage_instance, agent_id, run_id, &tenant).await;
    if let Some(pool) = lease::pool_for(storage_instance)
        && let Err(error) = lease::request_abort_run_scoped(&pool, scope, agent_id, run_id).await
    {
        tracing::warn!(%error, "Could not flag remote run lease for abort");
    }
    local
}

pub(super) fn resolve_active_thread_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
    resource_filter: Option<&str>,
    thread_filter: Option<&str>,
) -> Result<Option<RunTarget>, ThreadRunError> {
    handoff::resolve_active_thread_run(
        storage_instance,
        agent_id,
        run_id,
        resource_filter,
        thread_filter,
        None,
    )
}

pub(super) fn resolve_scoped_active_thread_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
    resource_filter: Option<&str>,
    thread_filter: Option<&str>,
    scope: &scarlett_runtime::pg::memory_api::MemoryScope,
) -> Result<Option<RunTarget>, ThreadRunError> {
    let tenant = RunTenant::new(scope);
    handoff::resolve_active_thread_run(
        storage_instance,
        agent_id,
        run_id,
        resource_filter,
        thread_filter,
        Some(&tenant),
    )
}

pub(super) fn cancel_queued(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    signal_ids: &[String],
) -> Vec<String> {
    handoff::cancel_queued(
        storage_instance,
        agent_id,
        resource_id,
        thread_id,
        signal_ids,
        None,
    )
}

pub(super) fn cancel_scoped_queued(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    signal_ids: &[String],
    scope: &scarlett_runtime::pg::memory_api::MemoryScope,
) -> Vec<String> {
    let tenant = RunTenant::new(scope);
    handoff::cancel_queued(
        storage_instance,
        agent_id,
        resource_id,
        thread_id,
        signal_ids,
        Some(&tenant),
    )
}

pub(super) async fn abort_scoped_thread(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    expected_run_id: Option<&str>,
    clear_pending: bool,
    scope: &scarlett_runtime::pg::memory_api::MemoryScope,
) -> Result<bool, ThreadRunError> {
    abort_thread_scoped(
        storage_instance,
        (scope.org_id(), scope.project_id()),
        agent_id,
        resource_id,
        thread_id,
        expected_run_id,
        clear_pending,
    )
    .await
}

#[cfg(test)]
#[path = "factory-scarlett-api-agent-subscribe-tests.rs"]
mod tests;
