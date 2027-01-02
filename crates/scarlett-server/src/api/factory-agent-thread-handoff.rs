#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::{oneshot, watch};

use super::{ActiveRun, ThreadChannel, ThreadKey, ThreadRunGuard, hub, prune_if_idle};

const DEFERRED_WORK_CAPACITY: usize = 64;
static NEXT_RUN_EPOCH: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ThreadRunError {
    AlreadyActive {
        active_run_id: String,
    },
    NoActiveRun,
    TargetRunMismatch {
        active_run_id: String,
        requested_run_id: String,
    },
    QueueFull,
    AmbiguousRunTarget,
    ReservationCanceled,
    RunIdentityExhausted,
    ModelRequired,
    DuplicateRunId,
    RunIdRequired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunTarget {
    pub(crate) resource_id: Option<String>,
    pub(crate) thread_id: String,
    pub(crate) run_id: String,
    pub(crate) model: String,
}

pub(crate) enum ThreadWorkAdmission {
    Immediate(ThreadRunGuard),
    Deferred(ThreadRunReservation),
}

pub(super) struct DeferredThreadWork {
    ticket: u64,
    new_run_id: String,
    model: String,
    signal_id: String,
    sender: oneshot::Sender<Result<RunPermit, ThreadRunError>>,
}

pub(crate) struct ThreadRunReservation {
    key: ThreadKey,
    ticket: u64,
    model: String,
    receiver: Option<oneshot::Receiver<Result<RunPermit, ThreadRunError>>>,
    finished: bool,
}

impl ThreadRunReservation {
    pub(crate) fn model(&self) -> &str {
        &self.model
    }

    pub(crate) async fn wait(mut self) -> Result<ThreadRunGuard, ThreadRunError> {
        let Some(receiver) = self.receiver.take() else {
            self.finished = true;
            return Err(ThreadRunError::ReservationCanceled);
        };
        let result = receiver
            .await
            .map_err(|_| ThreadRunError::ReservationCanceled)?;
        self.finished = true;
        result.map(RunPermit::into_guard)
    }
}

impl Drop for ThreadRunReservation {
    fn drop(&mut self) {
        if !self.finished {
            cancel_reservation(&self.key, self.ticket);
        }
    }
}

pub(super) struct RunPermit {
    key: ThreadKey,
    run_id: String,
    epoch: u64,
    cancellation: watch::Receiver<bool>,
    acknowledged: watch::Sender<bool>,
}

impl RunPermit {
    fn into_guard(self) -> ThreadRunGuard {
        ThreadRunGuard {
            key: self.key,
            run_id: self.run_id,
            epoch: self.epoch,
            cancellation: self.cancellation,
            acknowledged: self.acknowledged,
            finished: false,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn begin_thread_run(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
    model: &str,
    standalone: bool,
    starting: bool,
    tenant: Option<&super::RunTenant>,
) -> Result<ThreadRunGuard, ThreadRunError> {
    if run_id.is_empty() && !standalone {
        return Err(ThreadRunError::RunIdRequired);
    }
    if model.is_empty() {
        return Err(ThreadRunError::ModelRequired);
    }
    let key = match (standalone, tenant) {
        (true, Some(tenant)) => {
            ThreadKey::scoped_standalone_run(storage_instance, agent_id, thread_id, tenant)
        }
        (true, None) => ThreadKey::standalone_run(storage_instance, agent_id, thread_id),
        (false, Some(tenant)) => {
            ThreadKey::scoped(storage_instance, agent_id, resource_id, thread_id, tenant)
        }
        (false, None) => ThreadKey::new(storage_instance, agent_id, resource_id, thread_id),
    };
    let mut channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let channel = channels
        .entry(key.clone())
        .or_insert_with(ThreadChannel::new);
    if channel.deleting {
        return Err(ThreadRunError::ReservationCanceled);
    }
    if let Some(active) = &channel.active_run {
        return Err(ThreadRunError::AlreadyActive {
            active_run_id: active.run_id.clone(),
        });
    }
    if !channel.deferred.is_empty() {
        return Err(ThreadRunError::AlreadyActive {
            active_run_id: channel
                .deferred
                .front()
                .map(|work| work.new_run_id.clone())
                .unwrap_or_default(),
        });
    }
    activate_run(channel, key, run_id, model, None, starting).map(RunPermit::into_guard)
}

fn activate_run(
    channel: &mut ThreadChannel,
    key: ThreadKey,
    run_id: &str,
    model: &str,
    ticket: Option<u64>,
    starting: bool,
) -> Result<RunPermit, ThreadRunError> {
    let epoch = next_epoch()?;
    let (cancel, cancellation) = watch::channel(false);
    let (acknowledged, ack_receiver) = watch::channel(false);
    let pending = channel.idle_pending.drain(..).collect::<Vec<_>>();
    channel.active_run = Some(ActiveRun {
        run_id: run_id.to_owned(),
        model: model.to_owned(),
        epoch,
        ticket,
        cancel,
        acknowledged: ack_receiver,
        inbox: super::inbox::Inbox {
            admitted: pending.len(),
            pending,
            closed: false,
            starting,
        },
    });
    Ok(RunPermit {
        key,
        run_id: run_id.to_owned(),
        epoch,
        cancellation,
        acknowledged,
    })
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
    tenant: Option<&super::RunTenant>,
) -> Result<ThreadWorkAdmission, ThreadRunError> {
    if new_run_id.is_empty() || signal_id.is_empty() {
        return Err(ThreadRunError::RunIdRequired);
    }
    if model.is_some_and(str::is_empty) {
        return Err(ThreadRunError::ModelRequired);
    }
    if active_run_id_filter.is_some_and(str::is_empty) {
        return Err(ThreadRunError::NoActiveRun);
    }
    let key = tenant.map_or_else(
        || ThreadKey::new(storage_instance, agent_id, resource_id, thread_id),
        |tenant| ThreadKey::scoped(storage_instance, agent_id, resource_id, thread_id, tenant),
    );
    let mut channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !channels.contains_key(&key) {
        if active_run_id_filter.is_some() {
            return Err(ThreadRunError::NoActiveRun);
        }
        if model.is_none() {
            return Err(ThreadRunError::ModelRequired);
        }
    }
    let channel = channels
        .entry(key.clone())
        .or_insert_with(ThreadChannel::new);
    if channel.deleting {
        return Err(ThreadRunError::ReservationCanceled);
    }
    if let Some(active) = &channel.active_run {
        if active_run_id_filter.is_some_and(|expected| expected != active.run_id) {
            return Err(ThreadRunError::TargetRunMismatch {
                active_run_id: active.run_id.clone(),
                requested_run_id: active_run_id_filter.unwrap_or_default().to_owned(),
            });
        }
        if active.run_id == new_run_id
            || channel
                .deferred
                .iter()
                .any(|work| work.new_run_id == new_run_id)
        {
            return Err(ThreadRunError::DuplicateRunId);
        }
        if channel.deferred.len() >= DEFERRED_WORK_CAPACITY {
            return Err(ThreadRunError::QueueFull);
        }
        let selected_model = model.unwrap_or(&active.model).to_owned();
        let (ticket, next_ticket) = next_ticket(channel)?;
        channel.next_ticket = next_ticket;
        let (sender, receiver) = oneshot::channel();
        channel.deferred.push_back(DeferredThreadWork {
            ticket,
            new_run_id: new_run_id.to_owned(),
            model: selected_model.clone(),
            signal_id: signal_id.to_owned(),
            sender,
        });
        return Ok(ThreadWorkAdmission::Deferred(ThreadRunReservation {
            key,
            ticket,
            model: selected_model,
            receiver: Some(receiver),
            finished: false,
        }));
    }
    if !channel.deferred.is_empty() {
        return Err(ThreadRunError::AlreadyActive {
            active_run_id: channel
                .deferred
                .front()
                .map(|work| work.new_run_id.clone())
                .unwrap_or_default(),
        });
    }
    if active_run_id_filter.is_some() {
        return Err(ThreadRunError::NoActiveRun);
    }
    let Some(model) = model else {
        return Err(ThreadRunError::ModelRequired);
    };
    activate_run(channel, key, new_run_id, model, None, false)
        .map(RunPermit::into_guard)
        .map(ThreadWorkAdmission::Immediate)
}

pub(super) fn resolve_active_thread_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
    resource_filter: Option<&str>,
    thread_filter: Option<&str>,
    tenant: Option<&super::RunTenant>,
) -> Result<Option<RunTarget>, ThreadRunError> {
    let channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut found = None;
    for (key, channel) in channels.iter() {
        if key.standalone
            || key.storage_instance != storage_instance
            || key.agent_id != agent_id
            || tenant.is_some_and(|tenant| !tenant.matches(key.tenant.as_ref()))
            || resource_filter.is_some_and(|resource| key.resource_id.as_deref() != Some(resource))
            || thread_filter.is_some_and(|thread| key.thread_id != thread)
        {
            continue;
        }
        let Some(active) = channel
            .active_run
            .as_ref()
            .filter(|active| active.run_id == run_id)
        else {
            continue;
        };
        if found.is_some() {
            return Err(ThreadRunError::AmbiguousRunTarget);
        }
        found = Some(RunTarget {
            resource_id: key.resource_id.clone(),
            thread_id: key.thread_id.clone(),
            run_id: active.run_id.clone(),
            model: active.model.clone(),
        });
    }
    Ok(found)
}

pub(super) fn complete(key: &ThreadKey, run_id: &str, epoch: u64) {
    let mut channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(channel) = channels.get_mut(key) else {
        return;
    };
    channel.idle_pending.clear();
    let matches_active = channel
        .active_run
        .as_ref()
        .is_some_and(|active| active.run_id == run_id && active.epoch == epoch);
    if !matches_active {
        return;
    }
    if let Some(active) = channel.active_run.as_mut() {
        if !active.inbox.closed && !*active.cancel.borrow() {
            channel.idle_pending.extend(active.inbox.pending.drain(..));
        } else {
            active.inbox.pending.clear();
        }
    }
    channel.active_run = None;
    grant_next(channel, key);
    prune_if_idle(&mut channels, key);
}

pub(super) fn grant_next(channel: &mut ThreadChannel, key: &ThreadKey) {
    if channel.deleting {
        return;
    }
    loop {
        let Some(work) = channel.deferred.pop_front() else {
            return;
        };
        let permit = match activate_run(
            channel,
            key.clone(),
            &work.new_run_id,
            &work.model,
            Some(work.ticket),
            false,
        ) {
            Ok(permit) => permit,
            Err(error) => {
                let _ = work.sender.send(Err(error));
                while let Some(pending) = channel.deferred.pop_front() {
                    let _ = pending
                        .sender
                        .send(Err(ThreadRunError::RunIdentityExhausted));
                }
                return;
            }
        };
        if work.sender.send(Ok(permit)).is_err() {
            channel.active_run = None;
            continue;
        }
        return;
    }
}

fn cancel_reservation(key: &ThreadKey, ticket: u64) {
    let mut channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(channel) = channels.get_mut(key) else {
        return;
    };
    if let Some(index) = channel
        .deferred
        .iter()
        .position(|work| work.ticket == ticket)
    {
        channel.deferred.remove(index);
        prune_if_idle(&mut channels, key);
        return;
    }
    let active_to_cancel = channel.active_run.as_ref().and_then(|active| {
        (active.ticket == Some(ticket)).then(|| (active.run_id.clone(), active.epoch))
    });
    if let Some((run_id, epoch)) = active_to_cancel {
        if let Some(channel) = channels.get_mut(key)
            && channel
                .active_run
                .as_ref()
                .is_some_and(|active| active.run_id == run_id && active.epoch == epoch)
        {
            channel.active_run = None;
            grant_next(channel, key);
        }
        prune_if_idle(&mut channels, key);
    }
}

pub(super) async fn abort_thread(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    expected_run_id: Option<&str>,
    clear_pending: bool,
    tenant: Option<&super::RunTenant>,
) -> Result<bool, ThreadRunError> {
    let key = tenant.map_or_else(
        || ThreadKey::new(storage_instance, agent_id, resource_id, thread_id),
        |tenant| ThreadKey::scoped(storage_instance, agent_id, resource_id, thread_id, tenant),
    );
    let active = {
        let mut channels = hub()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(channel) = channels.get_mut(&key) else {
            return Ok(false);
        };
        if let Some(active) = channel.active_run.as_ref()
            && let Some(expected) = expected_run_id.filter(|expected| *expected != active.run_id)
        {
            return Err(ThreadRunError::TargetRunMismatch {
                active_run_id: active.run_id.clone(),
                requested_run_id: expected.to_owned(),
            });
        }
        if clear_pending {
            channel.idle_pending.clear();
            if let Some(active) = channel.active_run.as_mut() {
                active.inbox.pending.clear();
                active.inbox.closed = true;
            }
            while let Some(work) = channel.deferred.pop_front() {
                let _ = work.sender.send(Err(ThreadRunError::ReservationCanceled));
            }
        }
        let active = channel
            .active_run
            .as_ref()
            .map(|active| (active.cancel.clone(), active.acknowledged.clone()));
        if active.is_none() {
            prune_if_idle(&mut channels, &key);
        }
        active
    };
    abort_active(active).await
}

async fn abort_active(
    active: Option<(watch::Sender<bool>, watch::Receiver<bool>)>,
) -> Result<bool, ThreadRunError> {
    let Some((cancel, mut acknowledged)) = active else {
        return Ok(false);
    };
    if *acknowledged.borrow() {
        return Ok(false);
    }
    cancel.send_replace(true);
    tokio::time::timeout(std::time::Duration::from_secs(5), acknowledged.changed())
        .await
        .map_or(Ok(false), |result| {
            Ok(result.is_ok() && *acknowledged.borrow())
        })
}

pub(super) async fn abort_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
    tenant: &super::RunTenant,
) -> Result<Option<bool>, ThreadRunError> {
    let active = {
        let channels = hub()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut found = None;
        for (key, channel) in channels.iter() {
            if key.storage_instance != storage_instance
                || key.agent_id != agent_id
                || !tenant.matches(key.tenant.as_ref())
            {
                continue;
            }
            let Some(active) = channel
                .active_run
                .as_ref()
                .filter(|active| active.run_id == run_id)
            else {
                continue;
            };
            if found.is_some() {
                return Err(ThreadRunError::AmbiguousRunTarget);
            }
            found = Some((active.cancel.clone(), active.acknowledged.clone()));
        }
        found
    };
    match active {
        Some(active) => abort_active(Some(active)).await.map(Some),
        None => Ok(None),
    }
}

pub(super) fn cancel_queued(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    signal_ids: &[String],
    tenant: Option<&super::RunTenant>,
) -> Vec<String> {
    let key = tenant.map_or_else(
        || ThreadKey::new(storage_instance, agent_id, resource_id, thread_id),
        |tenant| ThreadKey::scoped(storage_instance, agent_id, resource_id, thread_id, tenant),
    );
    let mut channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(channel) = channels.get_mut(&key) else {
        return Vec::new();
    };
    let requested = |id: &str| signal_ids.iter().any(|requested| requested == id);
    let mut canceled = Vec::new();
    channel.idle_pending.retain(|follow_up| {
        let id = follow_up.signal["id"].as_str().unwrap_or_default();
        if requested(id) {
            canceled.push(id.to_owned());
            false
        } else {
            true
        }
    });
    if let Some(active) = channel.active_run.as_mut() {
        active.inbox.pending.retain(|follow_up| {
            let id = follow_up.signal["id"].as_str().unwrap_or_default();
            if requested(id) {
                canceled.push(id.to_owned());
                false
            } else {
                true
            }
        });
    }
    let mut retained = VecDeque::new();
    while let Some(work) = channel.deferred.pop_front() {
        if requested(&work.signal_id) {
            let _ = work.sender.send(Err(ThreadRunError::ReservationCanceled));
            canceled.push(work.signal_id);
        } else {
            retained.push_back(work);
        }
    }
    channel.deferred = retained;
    prune_if_idle(&mut channels, &key);
    let mut ordered = Vec::new();
    for id in signal_ids {
        if canceled.iter().any(|cancelled| cancelled == id) && !ordered.contains(id) {
            ordered.push(id.clone());
        }
    }
    ordered
}

fn next_epoch() -> Result<u64, ThreadRunError> {
    NEXT_RUN_EPOCH
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            current.checked_add(1)
        })
        .map_err(|_| ThreadRunError::RunIdentityExhausted)
}

fn next_ticket(channel: &ThreadChannel) -> Result<(u64, u64), ThreadRunError> {
    let current = channel.next_ticket;
    let next = current
        .checked_add(1)
        .ok_or(ThreadRunError::RunIdentityExhausted)?;
    Ok((current, next))
}
