#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::oneshot;

use super::{ActiveRun, ThreadChannel, ThreadEvent, ThreadKey, ThreadRunGuard, hub, prune_if_idle};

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
    new_run_id: String,
    model: String,
    receiver: Option<oneshot::Receiver<Result<RunPermit, ThreadRunError>>>,
    finished: bool,
}

impl ThreadRunReservation {
    pub(crate) fn new_run_id(&self) -> &str {
        &self.new_run_id
    }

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
}

impl RunPermit {
    fn into_guard(self) -> ThreadRunGuard {
        ThreadRunGuard {
            key: self.key,
            run_id: self.run_id,
            epoch: self.epoch,
            finished: false,
        }
    }
}

pub(super) fn begin_thread_run(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    run_id: &str,
    model: &str,
) -> Result<ThreadRunGuard, ThreadRunError> {
    if run_id.is_empty() {
        return Err(ThreadRunError::RunIdRequired);
    }
    if model.is_empty() {
        return Err(ThreadRunError::ModelRequired);
    }
    let key = ThreadKey::new(storage_instance, agent_id, resource_id, thread_id);
    let mut channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let channel = channels
        .entry(key.clone())
        .or_insert_with(ThreadChannel::new);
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
    let epoch = next_epoch()?;
    channel.active_run = Some(ActiveRun {
        run_id: run_id.to_owned(),
        model: model.to_owned(),
        epoch,
        ticket: None,
    });
    Ok(ThreadRunGuard {
        key,
        run_id: run_id.to_owned(),
        epoch,
        finished: false,
    })
}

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
    if new_run_id.is_empty() || signal_id.is_empty() {
        return Err(ThreadRunError::RunIdRequired);
    }
    if model.is_some_and(str::is_empty) {
        return Err(ThreadRunError::ModelRequired);
    }
    if active_run_id_filter.is_some_and(str::is_empty) {
        return Err(ThreadRunError::NoActiveRun);
    }
    let key = ThreadKey::new(storage_instance, agent_id, resource_id, thread_id);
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
            new_run_id: new_run_id.to_owned(),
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
    let epoch = next_epoch()?;
    channel.active_run = Some(ActiveRun {
        run_id: new_run_id.to_owned(),
        model: model.to_owned(),
        epoch,
        ticket: None,
    });
    Ok(ThreadWorkAdmission::Immediate(ThreadRunGuard {
        key,
        run_id: new_run_id.to_owned(),
        epoch,
        finished: false,
    }))
}

pub(super) fn resolve_active_thread_run(
    storage_instance: usize,
    agent_id: &str,
    run_id: &str,
    resource_filter: Option<&str>,
    thread_filter: Option<&str>,
) -> Result<Option<RunTarget>, ThreadRunError> {
    let channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut found = None;
    for (key, channel) in channels.iter() {
        if key.storage_instance != storage_instance
            || key.agent_id != agent_id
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

pub(super) fn complete(key: &ThreadKey, run_id: &str, epoch: u64, status: &'static str) {
    let mut channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(channel) = channels.get_mut(key) else {
        return;
    };
    let matches_active = channel
        .active_run
        .as_ref()
        .is_some_and(|active| active.run_id == run_id && active.epoch == epoch);
    if !matches_active {
        return;
    }
    let _ = channel.tx.send(super::ThreadEvent::RunStatus {
        run_id: run_id.to_owned(),
        status,
    });
    channel.active_run = None;
    grant_next(channel, key);
    prune_if_idle(&mut channels, key);
}

fn grant_next(channel: &mut ThreadChannel, key: &ThreadKey) {
    loop {
        let Some(work) = channel.deferred.pop_front() else {
            return;
        };
        let Ok(epoch) = next_epoch() else {
            let _ = work.sender.send(Err(ThreadRunError::RunIdentityExhausted));
            while let Some(pending) = channel.deferred.pop_front() {
                let _ = pending
                    .sender
                    .send(Err(ThreadRunError::RunIdentityExhausted));
            }
            return;
        };
        channel.active_run = Some(ActiveRun {
            run_id: work.new_run_id.clone(),
            model: work.model,
            epoch,
            ticket: Some(work.ticket),
        });
        let permit = RunPermit {
            key: key.clone(),
            run_id: work.new_run_id.clone(),
            epoch,
        };
        if work.sender.send(Ok(permit)).is_err() {
            channel.active_run = None;
            let _ = channel.tx.send(super::ThreadEvent::RunStatus {
                run_id: work.new_run_id,
                status: "aborted",
            });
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
            let _ = channel.tx.send(ThreadEvent::RunStatus {
                run_id,
                status: "aborted",
            });
            channel.active_run = None;
            grant_next(channel, key);
        }
        prune_if_idle(&mut channels, key);
    }
}

pub(super) fn cancel_queued(
    storage_instance: usize,
    agent_id: &str,
    resource_id: Option<&str>,
    thread_id: &str,
    signal_ids: &[String],
) -> Vec<String> {
    let key = ThreadKey::new(storage_instance, agent_id, resource_id, thread_id);
    let mut channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(channel) = channels.get_mut(&key) else {
        return Vec::new();
    };
    let mut canceled = Vec::new();
    let mut retained = VecDeque::new();
    while let Some(work) = channel.deferred.pop_front() {
        let matches_signal = signal_ids
            .iter()
            .any(|signal_id| signal_id == &work.signal_id);
        if matches_signal {
            let _ = work.sender.send(Err(ThreadRunError::ReservationCanceled));
            canceled.push(work.signal_id);
        } else {
            retained.push_back(work);
        }
    }
    channel.deferred = retained;
    prune_if_idle(&mut channels, &key);
    canceled
}

fn next_epoch() -> Result<u64, ThreadRunError> {
    NEXT_RUN_EPOCH
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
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
