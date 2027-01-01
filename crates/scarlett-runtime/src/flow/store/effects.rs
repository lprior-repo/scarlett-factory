use sqlx::{Postgres, Transaction};

use super::types::{Lease, MAX_PAYLOAD, Save, validate_json};

mod clocks;
mod completion;
mod dispatch;
mod signals;
mod spaces;
mod terminal;

const MAX_ACTIVE: usize = 1_000;
const MAX_BATCH: usize = 512;
const MAX_QUEUE: usize = 256;
const MAX_MACHINE: usize = 256;
const MAX_SANDBOX_REF: usize = 4_096;
const MAX_DELAY_MS: i64 = 31_536_000_000;

fn invalid(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned().into())
}

pub(super) async fn write(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    save: &Save,
) -> Result<(), sqlx::Error> {
    assert!(!lease.owner.is_empty());
    assert!(lease.execution >= 0);
    let single: [(&Lease, &Save); 1] = [(lease, save)];
    if !write_batch(tx, &single).await? {
        return Err(invalid("stale timer"));
    }
    Ok(())
}

fn validate_step(step: &super::types::QueuedStep) -> Result<(), sqlx::Error> {
    if step.firing < 0 || step.attempt < 0 {
        return Err(invalid("invalid step"));
    }
    if step.queue.is_empty() || step.queue.len() > MAX_QUEUE {
        return Err(invalid("invalid step"));
    }
    if step.machine.len() > MAX_MACHINE {
        return Err(invalid("invalid step"));
    }
    validate_json(&step.body, MAX_PAYLOAD)?;
    Ok(())
}

fn validate_timer(timer: &super::types::Timer) -> Result<(), sqlx::Error> {
    if timer.firing < 0 || timer.attempt < 0 {
        return Err(invalid("invalid timer"));
    }
    if timer.delay_ms < 0 || timer.delay_ms > MAX_DELAY_MS {
        return Err(invalid("invalid timer"));
    }
    if !matches!(timer.kind.as_str(), "retry" | "timeout" | "cancel_grace") {
        return Err(invalid("invalid timer"));
    }
    Ok(())
}

fn validate_scope(scope: &super::types::Scope) -> Result<(), sqlx::Error> {
    if scope.id < 0 {
        return Err(invalid("invalid scope transition"));
    }
    if scope.queue.is_empty() || scope.queue.len() > MAX_QUEUE {
        return Err(invalid("invalid scope transition"));
    }
    if !matches!(scope.state.as_str(), "acquiring" | "releasing") {
        return Err(invalid("invalid scope transition"));
    }
    if scope
        .machine
        .as_ref()
        .is_some_and(|machine| machine.len() > MAX_MACHINE)
    {
        return Err(invalid("scope field too large"));
    }
    if scope
        .sandbox_ref
        .as_ref()
        .is_some_and(|reference| reference.len() > MAX_SANDBOX_REF)
    {
        return Err(invalid("scope field too large"));
    }
    Ok(())
}

fn has_duplicate_step(steps: &[super::types::QueuedStep]) -> bool {
    assert!(steps.len() <= MAX_ACTIVE);
    for (index, step) in steps.iter().enumerate() {
        for other in steps.iter().skip(index + 1) {
            if other.firing == step.firing && other.attempt == step.attempt {
                return true;
            }
        }
    }
    false
}

fn has_duplicate_timer(timers: &[super::types::Timer]) -> bool {
    assert!(timers.len() <= MAX_ACTIVE);
    for (index, timer) in timers.iter().enumerate() {
        for other in timers.iter().skip(index + 1) {
            if other.firing == timer.firing
                && other.attempt == timer.attempt
                && other.kind == timer.kind
            {
                return true;
            }
        }
    }
    false
}

fn validate_save(save: &Save) -> Result<(), sqlx::Error> {
    let active = save
        .steps
        .len()
        .checked_add(save.timers.len())
        .and_then(|total| total.checked_add(save.scopes.len()))
        .and_then(|total| total.checked_add(save.signals.len()))
        .and_then(|total| total.checked_add(save.completed.len()))
        .and_then(|total| total.checked_add(save.fired.len()));
    let Some(active) = active else {
        return Err(invalid("effect limit exceeded"));
    };
    if active > MAX_ACTIVE {
        return Err(invalid("effect limit exceeded"));
    }
    assert!(active <= MAX_ACTIVE);
    if !save.steps.is_empty() || !save.timers.is_empty() || !save.scopes.is_empty() {
        if save.finish.is_some() {
            return Err(invalid("terminal save contains new work"));
        }
        if save.restart.is_some() {
            return Err(invalid("restart save contains new work"));
        }
    }
    for step in &save.steps {
        validate_step(step)?;
    }
    if has_duplicate_step(&save.steps) {
        return Err(invalid("invalid step"));
    }
    for timer in &save.timers {
        validate_timer(timer)?;
    }
    if has_duplicate_timer(&save.timers) {
        return Err(invalid("invalid timer"));
    }
    for scope in &save.scopes {
        validate_scope(scope)?;
    }
    Ok(())
}

pub(super) async fn write_batch(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<bool, sqlx::Error> {
    if batch.len() > MAX_BATCH {
        return Err(invalid("effect limit exceeded"));
    }
    for (_, save) in batch {
        validate_save(save)?;
    }
    assert!(batch.len() <= MAX_BATCH);
    if !clocks::apply(tx, batch).await? {
        return Ok(false);
    }
    assert!(batch.len() <= MAX_BATCH);
    completion::apply(tx, batch).await?;
    signals::apply(tx, batch).await?;
    dispatch::apply(tx, batch).await?;
    spaces::apply(tx, batch).await?;
    terminal::apply(tx, batch).await?;
    Ok(true)
}
