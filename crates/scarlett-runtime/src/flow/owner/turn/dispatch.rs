use uuid::Uuid;

use super::*;
use crate::flow::store::types::{QueuedStep, Scope, Timer};

const CANCEL_GRACE_MS: i64 = 30_000;
const MAX_DELAY_MS: u64 = 31_536_000_000;

fn scope_id(scope: ScopeId) -> Result<i32, Error> {
    i32::try_from(scope.get()).map_err(|_| invalid("invalid workspace scope"))
}

fn attempt_id(attempt: u32) -> Result<i32, Error> {
    i32::try_from(attempt).map_err(|_| invalid("invalid step attempt"))
}

fn timer(firing: FiringId, attempt: u32, kind: &str, delay: u64) -> Result<Timer, Error> {
    if delay > MAX_DELAY_MS {
        return Err(invalid("timer limit exceeded"));
    }
    Ok(Timer {
        firing: i64::from(firing.get()),
        attempt: attempt_id(attempt)?,
        kind: kind.to_owned(),
        delay_ms: delay as i64,
    })
}

impl<P: Policy> Turn<'_, P> {
    pub(super) fn acquire(&mut self, active: &Active, scope: ScopeId) -> Result<(), Error> {
        if active.spaces.contains_key(&scope.get()) || self.acquiring.contains(&scope) {
            return Ok(());
        }
        let mut needs_workspace = false;
        let mut required = steps::workspace::Capabilities::default();
        for node in active
            .state
            .live()
            .graph()
            .nodes
            .iter()
            .filter(|node| node.scope == scope)
        {
            needs_workspace |= steps::requires_workspace(&node.kind);
            required.model |= node.kind == "model";
            required.judge |= node.kind == "judge";
        }
        if needs_workspace {
            self.acquiring.insert(scope);
            self.save.scopes.push(Scope {
                id: scope_id(scope)?,
                state: "acquiring".to_owned(),
                queue: required.required_queue().to_owned(),
                machine: None,
                sandbox_ref: None,
            });
        }
        Ok(())
    }

    pub(super) fn release(&mut self, active: &mut Active, scope: ScopeId) -> Result<(), Error> {
        let id = scope_id(scope)?;
        if self.acquiring.remove(&scope) {
            self.save
                .scopes
                .retain(|row| row.id != id || row.state != "acquiring");
        }
        if let Some((machine, sandbox_ref)) = active.spaces.remove(&scope.get()) {
            self.save.scopes.push(Scope {
                id,
                state: "releasing".to_owned(),
                queue: "sandbox".to_owned(),
                machine: Some(machine),
                sandbox_ref: Some(sandbox_ref),
            });
        }
        Ok(())
    }

    pub(super) fn observe(&mut self, active: &mut Active, event: &Event) -> Result<(), Error> {
        if let Event::Acquired(scope) | Event::ScopeFailed(scope) = event {
            self.acquiring.remove(scope);
            let mut deferred = false;
            for command in owed(&active.state) {
                let Command::Admit {
                    firing: Some(id),
                    attempt,
                } = command
                else {
                    continue;
                };
                let Some((node, _)) = active.state.attempt(id) else {
                    continue;
                };
                let step = &active.state.live().graph().nodes[node.as_usize()];
                if step.scope != *scope || step.kind != "model" {
                    continue;
                }
                deferred = true;
                if matches!(event, Event::Acquired(_)) {
                    self.command(active, command)?;
                } else {
                    self.replies.push_back(Event::Admitted {
                        firing: Some(id),
                        attempt,
                        decision: Admission::Block("workspace acquisition failed".into()),
                    });
                }
            }
            if !deferred
                && matches!(event, Event::Acquired(_))
                && !active.state.held().any(|held| held == *scope)
            {
                self.release(active, *scope)?;
            }
        }
        match event {
            Event::ScopeFailed(scope) => {
                let id = scope_id(*scope)?;
                self.save
                    .scopes
                    .retain(|row| row.id != id || row.state != "acquiring");
                active.spaces.remove(&scope.get());
                self.pending.retain(|command| {
                    if let Command::Start {
                        firing,
                        attempt,
                        scope: pending,
                        ..
                    } = command
                        && pending == scope
                    {
                        self.replies.push_back(Event::Finished {
                            firing: *firing,
                            attempt: *attempt,
                            outcome: steps::failure("scope_failed"),
                        });
                        return false;
                    }
                    true
                });
            }
            Event::Finished {
                firing, attempt, ..
            } => {
                let id = i64::from(firing.get());
                let number = attempt_id(*attempt)?;
                self.save
                    .signals
                    .retain(|(f, a, _)| *f != id || *a != number);
                self.save
                    .timers
                    .retain(|t| t.firing != id || t.attempt != number || t.kind == "retry");
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn dispatch(&mut self, active: &Active) -> Result<(), Error> {
        for command in std::mem::take(&mut self.pending) {
            if matches!(&command, Command::Start { scope, .. } if self.acquiring.contains(scope)) {
                self.pending.push(command);
                continue;
            }
            let Command::Start {
                firing,
                node,
                attempt,
                generation,
                scope,
                inputs,
                config,
            } = command
            else {
                return Err(invalid("invalid pending command"));
            };
            let step = active
                .state
                .live()
                .graph()
                .nodes
                .get(node.as_usize())
                .ok_or_else(|| invalid("invalid step node"))?;
            if active.state.attempt(firing) != Some((node, attempt)) || step.scope != scope {
                return Err(invalid("step identity mismatch"));
            }
            let pin = active.spaces.get(&scope.get());
            if steps::requires_workspace(&step.kind) && pin.is_none() {
                return Err(invalid("missing workspace pin"));
            }
            let repeat = steps::repeat(&step.kind)?;
            let queue = steps::queue(&step.kind);
            let local = step.kind == "noop";
            let machine = pin.map_or("", |(host, _)| host);
            let key = StepKey {
                run_id: active.lease.run_id,
                execution: active.lease.execution,
                firing: i64::from(firing.get()),
                attempt: attempt_id(attempt)?,
            };
            let job = Job {
                kind: step.kind.to_owned(),
                node: step.name.to_owned(),
                config: config.as_ref().to_owned(),
                inputs: inputs
                    .into_iter()
                    .map(|token| token.payload.as_ref().to_owned())
                    .collect(),
                generation,
                scope: scope.get(),
                workspace: pin.map(|(_, path)| path.to_owned()),
            };
            let body = serde_json::to_string(&job).map_err(|_| invalid("invalid step job"))?;
            let failure = if body.len() > limits::MAX_PAYLOAD_BYTES {
                Some("input_limit")
            } else if !steps::results::safe(&job.config)
                || !job.inputs.iter().all(steps::results::safe)
            {
                Some("secret_input")
            } else {
                None
            };
            if let Some(class) = failure {
                self.replies.push_back(Event::Finished {
                    firing,
                    attempt,
                    outcome: steps::failure(class),
                });
                continue;
            }
            if let Some(timeout) = step.timeout_ms {
                self.save
                    .timers
                    .push(timer(firing, attempt, "timeout", timeout)?);
            }
            self.save.steps.push(QueuedStep {
                firing: key.firing,
                attempt: key.attempt,
                queue: queue.to_owned(),
                body,
                machine: machine.to_owned(),
                repeat,
            });
            if local {
                self.save.local.push((key.firing, key.attempt));
                self.local.push((key, job));
            }
            self.replies
                .push_back(Event::StepStarted { firing, attempt });
        }
        Ok(())
    }

    pub(super) fn retry(
        &mut self,
        state: &State,
        firing: FiringId,
        attempt: u32,
        delay_ms: u64,
    ) -> Result<(), Error> {
        let (node, _) = state
            .attempt(firing)
            .filter(|(_, current)| *current == attempt)
            .ok_or_else(|| invalid("invalid retry attempt"))?;
        let mut retry = timer(firing, attempt, "retry", delay_ms)?;
        if state.live().graph().nodes[node.as_usize()].retry.jitter && delay_ms > 1 {
            let floor = delay_ms.div_ceil(2);
            let draw = Uuid::new_v4().as_u128() as u64;
            retry.delay_ms = (floor + draw % (delay_ms - floor + 1)) as i64;
        }
        self.save.timers.push(retry);
        Ok(())
    }

    pub(super) fn cancelled(&mut self, firing: FiringId, attempt: u32) {
        self.replies.push_back(Event::Finished {
            firing,
            attempt,
            outcome: Outcome::new(Status::Cancelled, Value::Null),
        });
    }

    pub(super) fn control(
        &mut self,
        state: &State,
        firing: FiringId,
        control: Control,
    ) -> Result<(), Error> {
        let (node, attempt) = state
            .attempt(firing)
            .ok_or_else(|| invalid("invalid control target"))?;
        if let Control::Deliver(value) = control {
            if state.live().graph().nodes[node.as_usize()].kind == "ask"
                && self.running.contains(&firing)
            {
                self.replies.push_back(Event::Finished {
                    firing,
                    attempt,
                    outcome: steps::results::accept(Outcome::new(Status::Success, value)),
                });
            }
            return Ok(());
        }
        if let Some(index) = self.pending.iter().position(
            |command| matches!(command, Command::Start { firing: id, .. } if *id == firing),
        ) {
            self.pending.remove(index);
            self.cancelled(firing, attempt);
            return Ok(());
        }
        let id = i64::from(firing.get());
        let number = attempt_id(attempt)?;
        if self
            .save
            .steps
            .iter()
            .any(|step| step.firing == id && step.attempt == number)
        {
            self.replies.retain(|event| !matches!(event, Event::StepStarted { firing: f, attempt: n } if *f == firing && *n == attempt));
            self.save
                .timers
                .retain(|t| t.firing != id || t.attempt != number);
            self.save
                .steps
                .retain(|step| step.firing != id || step.attempt != number);
            self.save.local.retain(|pair| *pair != (id, number));
            self.local
                .retain(|(key, _)| key.firing != id || key.attempt != number);
            self.cancelled(firing, attempt);
            return Ok(());
        }
        if !self.running.contains(&firing) {
            return Ok(());
        }
        let kill = matches!(control, Control::Kill);
        if let Some((_, _, signal)) = self
            .save
            .signals
            .iter_mut()
            .find(|(f, a, _)| *f == id && *a == number)
        {
            if kill {
                *signal = "kill".to_owned();
            }
            return Ok(());
        }
        let signal = if kill { "kill" } else { "cancel" };
        self.save.signals.push((id, number, signal.to_owned()));
        if !kill {
            self.save.timers.push(Timer {
                firing: id,
                attempt: number,
                kind: "cancel_grace".to_owned(),
                delay_ms: CANCEL_GRACE_MS,
            });
        }
        Ok(())
    }
}
