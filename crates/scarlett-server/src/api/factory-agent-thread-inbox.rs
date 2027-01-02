use super::*;

const FOLLOW_UP_LIMIT: usize = 8;

pub(in crate::units) enum ControllerAdmission {
    Queued,
    Idle(FollowUp),
    Starting(FollowUp),
    Closing(FollowUp, tokio::sync::watch::Receiver<bool>),
}

pub(in crate::units) struct FollowUp {
    pub(in crate::units) signal: Value,
    pub(in crate::units) text: String,
}

#[derive(Default)]
pub(super) struct Inbox {
    pub(super) pending: Vec<FollowUp>,
    pub(super) admitted: usize,
    pub(super) closed: bool,
    pub(super) starting: bool,
}

pub(in crate::units) fn active_thread_run(
    instance: usize,
    agent: &str,
    resource: &str,
    thread: &str,
) -> Option<String> {
    active_key(ThreadKey::new(instance, agent, Some(resource), thread))
}

pub(super) fn active_thread_run_scoped(
    instance: usize,
    agent: &str,
    resource: &str,
    thread: &str,
    scope: &scarlett_runtime::pg::memory_api::MemoryScope,
) -> Option<String> {
    let tenant = RunTenant::new(scope);
    active_key(ThreadKey::scoped(
        instance,
        agent,
        Some(resource),
        thread,
        &tenant,
    ))
}

fn active_key(key: ThreadKey) -> Option<String> {
    let channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Some(channels.get(&key)?.active_run.as_ref()?.run_id.clone())
}

pub(in crate::units) fn queue_controller_signal(
    instance: usize,
    agent: &str,
    resource: &str,
    thread: &str,
    follow_up: FollowUp,
) -> Result<ControllerAdmission, ThreadRunError> {
    let key = ThreadKey::new(instance, agent, Some(resource), thread);
    let mut channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(channel) = channels.get_mut(&key) else {
        return Ok(ControllerAdmission::Idle(follow_up));
    };
    if channel.deleting {
        return Err(ThreadRunError::ReservationCanceled);
    }
    let Some(active) = channel.active_run.as_mut() else {
        return Ok(ControllerAdmission::Idle(follow_up));
    };
    if active.inbox.closed || *active.cancel.borrow() {
        return Ok(ControllerAdmission::Closing(
            follow_up,
            active.cancel.subscribe(),
        ));
    }
    if active.inbox.starting {
        return Ok(ControllerAdmission::Starting(follow_up));
    }
    if active.inbox.admitted >= FOLLOW_UP_LIMIT {
        return Err(ThreadRunError::QueueFull);
    }
    active.inbox.admitted += 1;
    active.inbox.pending.push(follow_up);
    Ok(ControllerAdmission::Queued)
}

pub(in crate::units) fn deliver_active_signal(
    instance: usize,
    agent: &str,
    run_id: &str,
    resource: &str,
    thread: &str,
    follow_up: FollowUp,
) -> Result<(), ThreadRunError> {
    deliver_key(
        ThreadKey::new(instance, agent, Some(resource), thread),
        run_id,
        follow_up,
    )
}

pub(super) fn deliver_active_signal_scoped(
    instance: usize,
    agent: &str,
    run_id: &str,
    resource: &str,
    thread: &str,
    follow_up: FollowUp,
    scope: &scarlett_runtime::pg::memory_api::MemoryScope,
) -> Result<(), ThreadRunError> {
    let tenant = RunTenant::new(scope);
    deliver_key(
        ThreadKey::scoped(instance, agent, Some(resource), thread, &tenant),
        run_id,
        follow_up,
    )
}

fn deliver_key(key: ThreadKey, run_id: &str, follow_up: FollowUp) -> Result<(), ThreadRunError> {
    let mut channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let active = channels
        .get_mut(&key)
        .filter(|channel| !channel.deleting)
        .and_then(|channel| channel.active_run.as_mut())
        .filter(|active| {
            active.run_id == run_id
                && !active.inbox.starting
                && !active.inbox.closed
                && !*active.cancel.borrow()
        })
        .ok_or(ThreadRunError::NoActiveRun)?;
    if active.inbox.admitted >= FOLLOW_UP_LIMIT {
        return Err(ThreadRunError::QueueFull);
    }
    active.inbox.admitted += 1;
    active.inbox.pending.push(follow_up);
    Ok(())
}

impl ThreadRunGuard {
    pub(in crate::units) fn open_inbox(&self) {
        let mut channels = hub()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(active) = channels
            .get_mut(&self.key)
            .and_then(|channel| channel.active_run.as_mut())
            && active.epoch == self.epoch
        {
            active.inbox.starting = false;
        }
    }

    pub(in crate::units) fn take_follow_ups(&self) -> Vec<FollowUp> {
        if self.key.standalone {
            return Vec::new();
        }
        let mut channels = hub()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(active) = channels
            .get_mut(&self.key)
            .and_then(|channel| channel.active_run.as_mut())
            .filter(|active| active.epoch == self.epoch)
        else {
            return Vec::new();
        };
        let pending = std::mem::take(&mut active.inbox.pending);
        active.inbox.closed = pending.is_empty();
        pending
    }
}
