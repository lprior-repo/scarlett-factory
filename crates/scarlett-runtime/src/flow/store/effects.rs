use sqlx::{Postgres, Transaction};

use super::types::{Lease, MAX_PAYLOAD, Save, validate_json};

mod clocks;
mod completion;
mod dispatch;
mod signals;
mod spaces;
mod terminal;

const MAX_ACTIVE: usize = 1_000;

fn invalid(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned().into())
}

pub(super) async fn write(
    tx: &mut Transaction<'_, Postgres>,
    lease: &Lease,
    save: &Save,
) -> Result<(), sqlx::Error> {
    if !write_batch(tx, std::slice::from_ref(&(lease, save))).await? {
        return Err(invalid("stale timer"));
    }
    Ok(())
}

pub(super) async fn write_batch(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<bool, sqlx::Error> {
    if batch.len() > 512 {
        return Err(invalid("effect limit exceeded"));
    }
    for (_, save) in batch {
        if save.steps.len()
            + save.timers.len()
            + save.scopes.len()
            + save.signals.len()
            + save.completed.len()
            + save.fired.len()
            > MAX_ACTIVE
        {
            return Err(invalid("effect limit exceeded"));
        }
    }

    for (_, save) in batch {
        if !save.steps.is_empty() || !save.timers.is_empty() || !save.scopes.is_empty() {
            if save.finish.is_some() {
                return Err(invalid("terminal save contains new work"));
            }
            if save.restart.is_some() {
                return Err(invalid("restart save contains new work"));
            }
        }
        for step in &save.steps {
            if step.firing < 0
                || step.attempt < 0
                || step.queue.is_empty()
                || step.queue.len() > 256
                || step.machine.len() > 256
            {
                return Err(invalid("invalid step"));
            }
            validate_json(&step.body, MAX_PAYLOAD)?;
        }
        for (index, step) in save.steps.iter().enumerate() {
            if save.steps[index + 1..]
                .iter()
                .any(|other| other.firing == step.firing && other.attempt == step.attempt)
            {
                return Err(invalid("invalid step"));
            }
        }
        for timer in &save.timers {
            if timer.firing < 0
                || timer.attempt < 0
                || timer.delay_ms < 0
                || timer.delay_ms > 31_536_000_000
                || !matches!(timer.kind.as_str(), "retry" | "timeout" | "cancel_grace")
            {
                return Err(invalid("invalid timer"));
            }
        }
        for (index, timer) in save.timers.iter().enumerate() {
            if save.timers[index + 1..].iter().any(|other| {
                other.firing == timer.firing
                    && other.attempt == timer.attempt
                    && other.kind == timer.kind
            }) {
                return Err(invalid("invalid timer"));
            }
        }
        for scope in &save.scopes {
            if scope.id < 0
                || scope.queue.is_empty()
                || scope.queue.len() > 256
                || !matches!(scope.state.as_str(), "acquiring" | "releasing")
            {
                return Err(invalid("invalid scope transition"));
            }
            if scope
                .machine
                .as_ref()
                .is_some_and(|machine| machine.len() > 256)
                || scope
                    .sandbox_ref
                    .as_ref()
                    .is_some_and(|reference| reference.len() > 4096)
            {
                return Err(invalid("scope field too large"));
            }
        }
    }

    if !clocks::apply(tx, batch).await? {
        return Ok(false);
    }
    completion::apply(tx, batch).await?;
    signals::apply(tx, batch).await?;
    dispatch::apply(tx, batch).await?;
    spaces::apply(tx, batch).await?;
    terminal::apply(tx, batch).await?;
    Ok(true)
}
