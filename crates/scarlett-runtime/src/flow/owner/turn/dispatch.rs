use std::rc::Rc;

use uuid::Uuid;

use super::*;
use crate::flow::store::types::{QueuedStep, Scope, Timer};

const CANCEL_GRACE_MS: i64 = 30_000;
const MAX_DELAY_MS: u64 = 31_536_000_000;

fn scope_id(scope: ScopeId) -> Result<i32, Error> {
    let id = i32::try_from(scope.get()).map_err(|_| invalid("invalid workspace scope"))?;
    Ok(id)
}

fn attempt_id(attempt: u32) -> Result<i32, Error> {
    let id = i32::try_from(attempt).map_err(|_| invalid("invalid step attempt"))?;
    Ok(id)
}

fn timer(firing: FiringId, attempt: u32, kind: &str, delay: u64) -> Result<Timer, Error> {
    assert!(delay <= MAX_DELAY_MS);
    let delay_ms = i64::try_from(delay).map_err(|_| invalid("invalid timer delay"))?;
    Ok(Timer {
        firing: i64::from(firing.get()),
        attempt: attempt_id(attempt)?,
        kind: kind.to_owned(),
        delay_ms,
    })
}

fn graph_node<'a>(state: &'a State, node: NodeId) -> Result<&'a scarlett_flow::graph::Node, Error> {
    let node = state
        .live()
        .graph()
        .nodes
        .get(node.as_usize())
        .ok_or_else(|| invalid("invalid step node"))?;
    Ok(node)
}

fn jittered_delay(delay_ms: u64, draw: u64) -> u64 {
    assert!(delay_ms <= MAX_DELAY_MS);
    if delay_ms <= 1 {
        return delay_ms;
    }
    let floor = delay_ms.div_ceil(2);
    assert!(floor >= 1);
    assert!(floor <= delay_ms);
    let span = match delay_ms.checked_sub(floor).and_then(|v| v.checked_add(1)) {
        Some(span) => span,
        None => 1,
    };
    assert!(span >= 1);
    assert!(span <= delay_ms);
    let result = match floor.checked_add(draw % span) {
        Some(result) => result,
        None => floor,
    };
    assert!(result >= floor);
    assert!(result <= delay_ms);
    result
}

fn build_job(
    step: &scarlett_flow::graph::Node,
    config: &Rc<Value>,
    inputs: Vec<Value>,
    generation: u32,
    scope: ScopeId,
    workspace: Option<&str>,
) -> Job {
    Job {
        kind: step.kind.to_owned(),
        node: step.name.to_owned(),
        config: config.as_ref().to_owned(),
        inputs,
        generation,
        scope: scope.get(),
        workspace: match workspace {
            Some(path) => Some(path.to_owned()),
            None => None,
        },
        stage_id: None,
    }
}

struct PreparedStart {
    firing: FiringId,
    attempt: u32,
    timeout: Option<u64>,
    stall: Option<u64>,
    run_stall: Option<u64>,
    key: StepKey,
    queue: String,
    machine: String,
    repeat: steps::Repeat,
    local: bool,
    job: Job,
    body: String,
    failure: Option<&'static str>,
}

fn prepare_start(active: &Active, command: Command) -> Result<PreparedStart, Error> {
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
    let step = graph_node(&active.state, node)?;
    assert!(i32::try_from(step.scope.get()).is_ok());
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
    let inputs = inputs
        .into_iter()
        .map(|token| token.payload.as_ref().to_owned())
        .collect();
    let workspace = match pin {
        Some((_, path)) => Some(path.as_str()),
        None => None,
    };
    let mut job = build_job(step, &config, inputs, generation, scope, workspace);
    if job.kind == "ask" && active.context.get("auto_answer") == Some(&Value::Bool(true)) {
        let settings = job.config.as_object_mut().ok_or_else(|| invalid("invalid question settings"))?;
        let spec = scarlett_flow::question::QuestionSpec::from_settings(settings)
            .map_err(|_| invalid("invalid question settings"))?;
        if spec.default.is_some() {
            settings.insert("auto_answer".into(), Value::Bool(true));
        }
    }
    if workspace.is_some() {
        let visit = active.state.firing_visit(firing).ok_or_else(|| invalid("missing stage visit"))?;
        job.stage_id = Some(crate::api_runs::stages::stage_id(&step.name, visit));
    }
    let body = serde_json::to_string(&job).map_err(|_| invalid("invalid step job"))?;
    let failure = payload_failure(&body, &job);
    Ok(PreparedStart {
        firing,
        attempt,
        timeout: step.timeout_ms,
        stall: step.stall_ms,
        run_stall: step.run_stall_ms,
        key,
        queue: queue.to_owned(),
        machine: machine.to_owned(),
        repeat,
        local,
        job,
        body,
        failure,
    })
}

fn payload_failure(body: &str, job: &Job) -> Option<&'static str> {
    if body.len() > limits::MAX_PAYLOAD_BYTES {
        Some("input_limit")
    } else if !steps::results::safe(&job.config) || !job.inputs.iter().all(steps::results::safe) {
        Some("secret_input")
    } else {
        None
    }
}

impl<P: Policy> Turn<'_, P> {
    pub(super) fn acquire(&mut self, active: &Active, scope: ScopeId) -> Result<(), Error> {
        assert!(i32::try_from(scope.get()).is_ok());
        if active.spaces.contains_key(&scope.get()) || self.acquiring.contains(&scope) {
            return Ok(());
        }
        if let Some(queue) = steps::workspace::scope_queue(active.state.live().graph(), scope) {
            self.acquiring.insert(scope);
            self.save.scopes.push(Scope {
                id: scope_id(scope)?,
                state: "acquiring".to_owned(),
                queue: queue.to_owned(),
                machine: None,
                sandbox_ref: None,
            });
        }
        Ok(())
    }

    pub(super) fn release(&mut self, active: &mut Active, scope: ScopeId) -> Result<(), Error> {
        assert!(i32::try_from(scope.get()).is_ok());
        let id = scope_id(scope)?;
        let queued = self
            .save
            .scopes
            .iter()
            .any(|row| row.id == id && row.state == "acquiring");
        if queued {
            self.acquiring.remove(&scope);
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
        match event {
            Event::Acquired(scope) | Event::ScopeFailed(scope) => {
                self.observe_acquire_event(active, *scope, event)?;
            }
            _ => {}
        }
        match event {
            Event::ScopeFailed(scope) => {
                self.observe_scope_failed(active, *scope)?;
            }
            Event::Finished {
                firing, attempt, ..
            } => {
                self.observe_finished(*firing, *attempt)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn observe_acquire_event(
        &mut self,
        active: &mut Active,
        scope: ScopeId,
        event: &Event,
    ) -> Result<(), Error> {
        assert!(i32::try_from(scope.get()).is_ok());
        self.acquiring.remove(&scope);
        active.acquiring.remove(&scope.get());
        let deferred = self.admit_deferred(active, scope, event)?;
        if !deferred
            && matches!(event, Event::Acquired(_))
            && !active.state.held().any(|held| held == scope)
        {
            self.release(active, scope)?;
        }
        Ok(())
    }

    fn admit_deferred(
        &mut self,
        active: &mut Active,
        scope: ScopeId,
        event: &Event,
    ) -> Result<bool, Error> {
        assert!(i32::try_from(scope.get()).is_ok());
        let commands = owed(&active.state);
        let mut deferred = false;
        for command in commands {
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
            let step = graph_node(&active.state, node)?;
            if step.scope != scope || step.kind != "model" {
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
        Ok(deferred)
    }

    fn observe_scope_failed(&mut self, active: &mut Active, scope: ScopeId) -> Result<(), Error> {
        assert!(i32::try_from(scope.get()).is_ok());
        let id = scope_id(scope)?;
        self.save
            .scopes
            .retain(|row| row.id != id || row.state != "acquiring");
        active.spaces.remove(&scope.get());
        active.acquiring.remove(&scope.get());
        let (stranded, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|command| matches!(command, Command::Start { scope: pending, .. } if *pending == scope));
        self.pending = kept;
        for command in stranded {
            if let Command::Start {
                firing, attempt, ..
            } = command
            {
                self.replies.push_back(Event::Finished {
                    firing,
                    attempt,
                    outcome: steps::failure("scope_failed"),
                });
            }
        }
        Ok(())
    }

    fn observe_finished(&mut self, firing: FiringId, attempt: u32) -> Result<(), Error> {
        let id = i64::from(firing.get());
        let number = attempt_id(attempt)?;
        self.save
            .signals
            .retain(|(f, a, _)| *f != id || *a != number);
        self.save
            .timers
            .retain(|t| t.firing != id || t.attempt != number || t.kind == "retry");
        Ok(())
    }

    pub(super) fn dispatch(&mut self, active: &Active) -> Result<(), Error> {
        for command in std::mem::take(&mut self.pending) {
            if matches!(&command, Command::Start { scope, .. } if self.acquiring.contains(scope)) {
                self.pending.push(command);
                continue;
            }
            self.dispatch_start(active, command)?;
        }
        Ok(())
    }

    fn dispatch_start(&mut self, active: &Active, command: Command) -> Result<(), Error> {
        let prepared = prepare_start(active, command)?;
        if let Some(class) = prepared.failure {
            self.replies.push_back(Event::Finished {
                firing: prepared.firing,
                attempt: prepared.attempt,
                outcome: steps::failure(class),
            });
            return Ok(());
        }
        self.record_start(prepared)
    }

    fn record_start(&mut self, prepared: PreparedStart) -> Result<(), Error> {
        if let Some(timeout) = prepared.timeout {
            self.save.timers.push(timer(
                prepared.firing,
                prepared.attempt,
                "timeout",
                timeout,
            )?);
        }
        let step_stall = if prepared.queue != "wait" || prepared.job.kind == "workflow" {
            prepared.stall
        } else {
            None
        };
        for (kind, limit) in [("stall", step_stall), ("run_stall", prepared.run_stall)] {
            if let Some(ms) = limit.filter(|ms| *ms != 0) {
                self.save.timers.push(timer(prepared.firing, prepared.attempt, kind, ms)?);
            }
        }
        self.save.steps.push(QueuedStep {
            firing: prepared.key.firing,
            attempt: prepared.key.attempt,
            queue: prepared.queue,
            body: prepared.body,
            machine: prepared.machine,
            repeat: prepared.repeat,
        });
        if prepared.local {
            self.save
                .local
                .push((prepared.key.firing, prepared.key.attempt));
            self.local.push((prepared.key, prepared.job));
        }
        self.replies.push_back(Event::StepStarted {
            firing: prepared.firing,
            attempt: prepared.attempt,
        });
        Ok(())
    }

    pub(super) fn retry(
        &mut self,
        state: &State,
        firing: FiringId,
        attempt: u32,
        delay_ms: u64,
    ) -> Result<(), Error> {
        assert!(delay_ms <= MAX_DELAY_MS);
        let (node, _) = state
            .attempt(firing)
            .filter(|(_, current)| *current == attempt)
            .ok_or_else(|| invalid("invalid retry attempt"))?;
        assert!(node.as_usize() < state.live().graph().nodes.len());
        let mut retry = timer(firing, attempt, "retry", delay_ms)?;
        if graph_node(state, node)?.retry.jitter {
            let draw = u64::try_from(Uuid::new_v4().as_u128() % (u128::from(u64::MAX) + 1))
                .map_err(|_| invalid("invalid jitter draw"))?;
            retry.delay_ms = i64::try_from(jittered_delay(delay_ms, draw))
                .map_err(|_| invalid("invalid jittered delay"))?;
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
        assert!(node.as_usize() < state.live().graph().nodes.len());
        if let Control::Deliver(value) = control {
            return self.control_deliver(state, firing, attempt, value);
        }
        if self.control_pending(firing, attempt)? {
            return Ok(());
        }
        if self.control_queued(firing, attempt)? {
            return Ok(());
        }
        self.control_running(state, firing, attempt, control)
    }

    fn control_deliver(
        &mut self,
        state: &State,
        firing: FiringId,
        attempt: u32,
        value: Value,
    ) -> Result<(), Error> {
        let (node, _) = state
            .attempt(firing)
            .ok_or_else(|| invalid("invalid control target"))?;
        assert!(node.as_usize() < state.live().graph().nodes.len());
        if graph_node(state, node)?.kind == "ask" && self.running.contains(&firing) {
            self.replies.push_back(Event::Finished {
                firing,
                attempt,
                outcome: steps::results::accept(Outcome::new(Status::Success, value)),
            });
        }
        Ok(())
    }

    fn control_pending(&mut self, firing: FiringId, attempt: u32) -> Result<bool, Error> {
        let index = self.pending.iter().position(
            |command| matches!(command, Command::Start { firing: id, .. } if *id == firing),
        );
        let Some(index) = index else {
            return Ok(false);
        };
        self.pending.remove(index);
        self.cancelled(firing, attempt);
        Ok(true)
    }

    fn control_queued(&mut self, firing: FiringId, attempt: u32) -> Result<bool, Error> {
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
            return Ok(true);
        }
        Ok(false)
    }

    fn control_running(
        &mut self,
        _state: &State,
        firing: FiringId,
        attempt: u32,
        control: Control,
    ) -> Result<(), Error> {
        let id = i64::from(firing.get());
        let number = attempt_id(attempt)?;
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

#[cfg(test)]
mod tests {
    use super::jittered_delay;

    #[test]
    fn jittered_delay_stays_within_bounds() {
        let mut delay_ms = 2u64;
        while delay_ms <= 256 {
            let floor = delay_ms.div_ceil(2);
            let mut draw = 0u64;
            while draw < 1000 {
                let got = jittered_delay(delay_ms, draw);
                assert!(floor <= got);
                assert!(got <= delay_ms);
                draw += 1;
            }
            delay_ms += 1;
        }
    }

    #[test]
    fn jittered_delay_spans_the_full_range() {
        let mut delay_ms = 2u64;
        while delay_ms <= 64 {
            let floor = delay_ms.div_ceil(2);
            let mut min = u64::MAX;
            let mut max = 0u64;
            let mut draw = 0u64;
            while draw <= delay_ms - floor {
                let got = jittered_delay(delay_ms, draw);
                if got < min {
                    min = got;
                }
                if got > max {
                    max = got;
                }
                draw += 1;
            }
            assert!(min == floor);
            assert!(max == delay_ms);
            delay_ms += 1;
        }
    }

    #[test]
    fn jittered_delay_extremes_hit_floor_and_ceiling() {
        let mut delay_ms = 2u64;
        while delay_ms <= 256 {
            let floor = delay_ms.div_ceil(2);
            assert!(jittered_delay(delay_ms, 0) == floor);
            assert!(jittered_delay(delay_ms, delay_ms - floor) == delay_ms);
            delay_ms += 1;
        }
    }

    #[test]
    fn jittered_delay_is_deterministic_for_a_seed() {
        let delays = [2u64, 3, 100, 101, 10_000];
        let mut di = 0usize;
        while di < delays.len() {
            let delay_ms = delays[di];
            let draws = [0u64, 1, 42, 1_000_000, u64::MAX];
            let mut ri = 0usize;
            while ri < draws.len() {
                let draw = draws[ri];
                assert!(jittered_delay(delay_ms, draw) == jittered_delay(delay_ms, draw));
                ri += 1;
            }
            di += 1;
        }
    }

    #[test]
    fn jittered_delay_varies_with_the_draw() {
        let delay_ms = 100u64;
        assert!(jittered_delay(delay_ms, 1) != jittered_delay(delay_ms, 2));
        let range = delay_ms - delay_ms.div_ceil(2) + 1;
        assert!(jittered_delay(delay_ms, 5) == jittered_delay(delay_ms, 5 + range));
    }

    #[test]
    fn jittered_delay_is_identity_for_trivial_delays() {
        assert!(jittered_delay(0, 42) == 0);
        assert!(jittered_delay(1, 42) == 1);
    }
}
