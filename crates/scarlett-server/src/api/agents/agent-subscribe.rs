#![forbid(unsafe_code)]

use super::ProjectReads;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use uuid::Uuid;
#[path = "agent-thread-handoff.rs"]
mod handoff;
#[path = "agent-thread-lease.rs"]
pub(crate) mod lease;
pub(super) use handoff::{RunTarget, ThreadRunError, ThreadWorkAdmission};
#[path = "agent-thread-inbox.rs"]
mod inbox;
pub(super) use inbox::{ControllerAdmission, FollowUp, queue_controller_signal};
pub(super) use inbox::{active_thread_run, deliver_active_signal};
pub(crate) use inbox::{active_thread_run_scoped, deliver_active_signal_scoped};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ThreadScope {
    org_id: String,
    project_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ThreadKey {
    storage_instance: usize,
    scope: Option<ThreadScope>,
    agent_id: String,
    resource_id: Option<String>,
    thread_id: String,
    standalone: bool,
}

impl ThreadKey {
    fn new(
        storage_instance: usize,
        agent_id: &str,
        resource_id: Option<&str>,
        thread_id: &str,
    ) -> Self {
        Self::new_in_scope(storage_instance, None, agent_id, resource_id, thread_id)
    }

    fn new_in_scope(
        storage_instance: usize,
        scope: Option<(&str, Uuid)>,
        agent_id: &str,
        resource_id: Option<&str>,
        thread_id: &str,
    ) -> Self {
        Self {
            storage_instance,
            scope: scope.map(|(org_id, project_id)| ThreadScope {
                org_id: org_id.to_owned(),
                project_id,
            }),
            agent_id: agent_id.to_owned(),
            resource_id: resource_id
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            thread_id: thread_id.to_owned(),
            standalone: false,
        }
    }

    fn standalone_run(storage_instance: usize, agent_id: &str, run_id: &str) -> Self {
        Self::standalone_run_in_scope(storage_instance, None, agent_id, run_id)
    }

    fn standalone_run_in_scope(
        storage_instance: usize,
        scope: Option<(&str, Uuid)>,
        agent_id: &str,
        run_id: &str,
    ) -> Self {
        Self {
            storage_instance,
            scope: scope.map(|(org_id, project_id)| ThreadScope {
                org_id: org_id.to_owned(),
                project_id,
            }),
            agent_id: agent_id.to_owned(),
            resource_id: None,
            thread_id: run_id.to_owned(),
            standalone: true,
        }
    }

    fn scope(&self) -> Option<(&str, Uuid)> {
        self.scope
            .as_ref()
            .map(|scope| (scope.org_id.as_str(), scope.project_id))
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
    cancellation: tokio::sync::watch::Sender<bool>,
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

    pub(super) fn cancellation_signal(&self) -> tokio::sync::watch::Sender<bool> {
        self.cancellation.clone()
    }

    pub(super) fn is_cancelled(&self) -> bool {
        *self.cancellation.borrow()
    }

    pub(super) fn cancelled(&self) -> impl Future<Output = ()> + use<> {
        let mut rx = self.cancellation.subscribe();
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
        None,
        agent_id,
        resource_id,
        thread_id,
        expected_run_id,
        clear_pending,
    )
    .await;
    let Some(pool) = lease::pool_for(storage_instance) else {
        return local;
    };
    let accepted = lease::request_abort(&pool, agent_id, resource_id, thread_id, expected_run_id)
        .await
        .map_err(|_| ThreadRunError::ReservationCanceled)?;
    local.map(|acknowledged| acknowledged || accepted)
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
    let local = handoff::abort_thread(
        storage_instance,
        Some(scope),
        agent_id,
        resource_id,
        thread_id,
        expected_run_id,
        clear_pending,
    )
    .await;
    let Some(pool) = lease::pool_for(storage_instance) else {
        return local;
    };
    let accepted = lease::request_abort_scoped(
        &pool,
        scope,
        agent_id,
        resource_id,
        thread_id,
        expected_run_id,
    )
    .await
    .map_err(|_| ThreadRunError::ReservationCanceled)?;
    local.map(|acknowledged| acknowledged || accepted)
}

pub(super) fn begin_standalone_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
    model: &str,
) -> Result<ThreadRunGuard, ThreadRunError> {
    handoff::begin_thread_run(
        storage_instance,
        None,
        agent_id,
        None,
        run_id,
        run_id,
        model,
        true,
        false,
    )
}

pub(super) fn begin_standalone_run_scoped(
    storage_instance: usize,
    scope: (&str, Uuid),
    agent_id: &str,
    run_id: &str,
    model: &str,
) -> Result<ThreadRunGuard, ThreadRunError> {
    handoff::begin_thread_run(
        storage_instance,
        Some(scope),
        agent_id,
        None,
        run_id,
        run_id,
        model,
        true,
        false,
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
        None,
        agent_id,
        resource_id,
        thread_id,
        run_id,
        model,
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn begin_thread_run_scoped(
    storage_instance: usize,
    scope: (&str, Uuid),
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
    model: &str,
) -> Result<ThreadRunGuard, ThreadRunError> {
    handoff::begin_thread_run(
        storage_instance,
        Some(scope),
        agent_id,
        resource_id,
        thread_id,
        run_id,
        model,
        false,
        false,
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
        None,
        "code",
        Some(resource_id),
        thread_id,
        run_id,
        model,
        false,
        true,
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
        None,
        agent_id,
        resource_id,
        thread_id,
        new_run_id,
        active_run_id_filter,
        model,
        signal_id,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn reserve_thread_work_scoped(
    storage_instance: usize,
    scope: (&str, Uuid),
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
        Some(scope),
        agent_id,
        resource_id,
        thread_id,
        new_run_id,
        active_run_id_filter,
        model,
        signal_id,
    )
}

pub(super) async fn abort_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
) -> Result<Option<bool>, ThreadRunError> {
    let local = handoff::abort_run(storage_instance, None, agent_id, run_id).await?;
    let Some(pool) = lease::pool_for(storage_instance) else {
        return Ok(local);
    };
    let accepted = lease::request_abort_run(&pool, agent_id, run_id)
        .await
        .map_err(|_| ThreadRunError::ReservationCanceled)?;
    Ok(if accepted { Some(true) } else { local })
}

pub(super) async fn abort_run_scoped(
    storage_instance: usize,
    scope: (&str, uuid::Uuid),
    agent_id: &str,
    run_id: &str,
) -> Result<Option<bool>, ThreadRunError> {
    let local = handoff::abort_run(storage_instance, Some(scope), agent_id, run_id).await?;
    let Some(pool) = lease::pool_for(storage_instance) else {
        return Ok(local);
    };
    let accepted = lease::request_abort_run_scoped(&pool, scope, agent_id, run_id)
        .await
        .map_err(|_| ThreadRunError::ReservationCanceled)?;
    Ok(if accepted { Some(true) } else { local })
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
        None,
        agent_id,
        run_id,
        resource_filter,
        thread_filter,
    )
}

pub(super) fn active_thread_run_in_scope(
    storage_instance: usize,
    scope: (&str, Uuid),
    agent_id: &str,
    resource_id: &str,
    thread_id: &str,
) -> Option<String> {
    active_thread_run_scoped(storage_instance, Some(scope), agent_id, resource_id, thread_id)
}

pub(super) fn deliver_active_signal_in_scope(
    storage_instance: usize,
    scope: (&str, Uuid),
    agent_id: &str,
    run_id: &str,
    resource_id: &str,
    thread_id: &str,
    follow_up: FollowUp,
) -> Result<(), ThreadRunError> {
    deliver_active_signal_scoped(
        storage_instance,
        Some(scope),
        agent_id,
        run_id,
        resource_id,
        thread_id,
        follow_up,
    )
}

pub(super) fn resolve_active_thread_run_scoped(
    storage_instance: usize,
    scope: (&str, Uuid),
    agent_id: &str,
    run_id: &str,
    resource_filter: Option<&str>,
    thread_filter: Option<&str>,
) -> Result<Option<RunTarget>, ThreadRunError> {
    handoff::resolve_active_thread_run(
        storage_instance,
        Some(scope),
        agent_id,
        run_id,
        resource_filter,
        thread_filter,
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
        None,
        agent_id,
        resource_id,
        thread_id,
        signal_ids,
    )
}

pub(super) fn cancel_queued_scoped(
    storage_instance: usize,
    scope: (&str, Uuid),
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    signal_ids: &[String],
) -> Vec<String> {
    handoff::cancel_queued(
        storage_instance,
        Some(scope),
        agent_id,
        resource_id,
        thread_id,
        signal_ids,
    )
}

#[cfg(test)]
#[path = "agent-subscribe-tests.rs"]
mod tests;
