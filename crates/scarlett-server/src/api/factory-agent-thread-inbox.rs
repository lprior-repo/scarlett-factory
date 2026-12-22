use super::*;

const FOLLOW_UP_LIMIT: usize = 8;
const IDLE_STEER_LIMIT: usize = 8;

pub(in crate::units) struct FollowUp {
    pub(in crate::units) signal: Value,
    pub(in crate::units) text: String,
}

#[derive(Default)]
pub(super) struct Inbox {
    pub(super) pending: Vec<FollowUp>,
    pub(super) admitted: usize,
    pub(super) closed: bool,
}

pub(in crate::units) fn active_thread_run(
    instance: usize,
    agent: &str,
    resource: &str,
    thread: &str,
) -> Option<String> {
    let key = ThreadKey::new(instance, agent, Some(resource), thread);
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
) -> Result<Option<String>, ThreadRunError> {
    let key = ThreadKey::new(instance, agent, Some(resource), thread);
    let mut channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let channel = channels.entry(key).or_insert_with(ThreadChannel::new);
    if let Some(active) = channel.active_run.as_mut() {
        if active.inbox.closed || *active.cancel.borrow() {
            return Err(ThreadRunError::NoActiveRun);
        }
        if active.inbox.admitted >= FOLLOW_UP_LIMIT {
            return Err(ThreadRunError::QueueFull);
        }
        active.inbox.admitted += 1;
        active.inbox.pending.push(follow_up);
        return Ok(Some(active.run_id.clone()));
    }
    if channel.idle_pending.len() >= IDLE_STEER_LIMIT {
        return Err(ThreadRunError::QueueFull);
    }
    channel.idle_pending.push_back(follow_up);
    Ok(None)
}

pub(in crate::units) fn deliver_active_signal(
    instance: usize,
    agent: &str,
    run_id: &str,
    resource: &str,
    thread: &str,
    follow_up: FollowUp,
) -> Result<(), ThreadRunError> {
    let key = ThreadKey::new(instance, agent, Some(resource), thread);
    let mut channels = hub()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let active = channels
        .get_mut(&key)
        .and_then(|channel| channel.active_run.as_mut())
        .filter(|active| {
            active.run_id == run_id && !active.inbox.closed && !*active.cancel.borrow()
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
