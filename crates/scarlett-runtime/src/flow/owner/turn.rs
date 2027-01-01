use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use scarlett_flow::engine::{Admission, Control, Outcome, RunStatus, Status, Target};
use scarlett_flow::ids::{FiringId, NodeId, ScopeId};
use scarlett_flow::{Command, Event, Out, Record, State, apply, limits, owed};
use serde_json::Value;
use sqlx::Error;

use super::{Active, AdmitRequest, Pending, Policy, PolicyView, Ready, Reply, RouteRequest, wire};
use crate::flow::steps::{self, Job};
use crate::flow::store::types::{Save, StepKey};

mod dispatch;

fn invalid(message: &str) -> Error {
    Error::Protocol(message.to_owned())
}

struct Turn<'a, P> {
    policy: &'a P,
    view: PolicyView,
    reservations: BTreeMap<(i64, i32), i64>,
    save: Save,
    local: Vec<(StepKey, Job)>,
    replies: VecDeque<Event>,
    pending: Vec<Command>,
    acquiring: BTreeSet<ScopeId>,
    running: BTreeSet<FiringId>,
}

const MAX_TURN_ITERATIONS: usize = limits::MAX_LOG_RECORDS;

pub(super) fn prepare(
    mut active: Active,
    ready: Ready,
    policy: &impl Policy,
    view: &PolicyView,
    machine: &str,
) -> Result<Pending, Error> {
    if active.project != view.project || view.remaining < 0 || machine.is_empty() {
        return Err(invalid("invalid policy view"));
    }
    let pending = active.state.pending_starts();
    let acquiring = pending
        .iter()
        .filter_map(|command| match command {
            Command::Start { scope, .. } => Some(*scope),
            _ => None,
        })
        .collect();
    let mut turn = Turn {
        policy,
        view: PolicyView {
            capacity: free_capacity(&active.state),
            ..view.to_owned()
        },
        reservations: BTreeMap::new(),
        save: Save {
            applied: ready.applied,
            completed: ready.completed,
            fired: ready.fired,
            ..Save::default()
        },
        local: Vec::new(),
        replies: VecDeque::new(),
        pending,
        acquiring,
        running: BTreeSet::new(),
    };
    let mut inputs = ready.events.into_iter().peekable();
    let mut recheck = ready.recheck.into_iter();
    let mut out = Out::default();
    let mut iterations = 0;
    loop {
        iterations += 1;
        assert!(iterations <= MAX_TURN_ITERATIONS);
        let incoming_stop = matches!(inputs.peek(), Some(Event::Cancel(_) | Event::Kill(_)));
        let event = if active.state.finished() || incoming_stop {
            inputs.next()
        } else {
            turn.replies.pop_front().or_else(|| inputs.next())
        };
        let event = match event {
            Some(event) => event,
            None if active.state.finished() => break,
            None => {
                if let Some((id, attempt)) = recheck.next() {
                    let firing = Some(id);
                    if active.state.awaits_decision(&Event::Admitted {
                        firing,
                        attempt,
                        decision: Admission::Admit,
                    }) {
                        turn.command(&mut active, Command::Admit { firing, attempt })?;
                    }
                    continue;
                }
                turn.dispatch(&active)?;
                if turn.replies.is_empty() {
                    turn.readmit(&mut active)?;
                }
                let Some(event) = turn.replies.pop_front() else {
                    break;
                };
                event
            }
        };
        if matches!(event, Event::Admitted { .. } | Event::Routed { .. })
            && !active.state.awaits_decision(&event)
        {
            continue;
        }
        let delivered = match &event {
            Event::Deliver { firing, .. } => Some(*firing),
            _ => None,
        };
        let cancelling = matches!(event, Event::Cancel(Target::Root));
        turn.observe(&mut active, &event)?;
        (active.state, out) = apply(active.state, event, out);
        for record in &out.records {
            let payload = match record {
                Record::Emitted { token, .. } => Some(&token.payload),
                Record::Expanded { items, .. } => Some(items),
                _ => None,
            };
            if payload.is_some_and(|value| !steps::results::safe(value)) {
                return Err(invalid("unsafe engine payload"));
            }
            let encoded = wire::encode(record)?;
            active.bytes_since_snapshot += encoded.body.len();
            turn.save.records.push(encoded);
        }
        if delivered.is_some()
            || out
                .commands
                .iter()
                .any(|cmd| matches!(cmd, Command::Control { .. }))
        {
            turn.running.clear();
            turn.running
                .extend(owed(&active.state).into_iter().filter_map(|cmd| match cmd {
                    Command::Start { firing, .. } => Some(firing),
                    _ => None,
                }));
        }
        if let Some(firing) = delivered
            && out.commands.is_empty()
            && let Some((node, attempt)) = active.state.attempt(firing)
            && active.state.live().graph().nodes[node.as_usize()].kind == "ask"
            && turn.running.contains(&firing)
        {
            turn.cancelled(firing, attempt);
        }
        if cancelling
            && out.commands.is_empty()
            && matches!(
                owed(&active.state).first(),
                Some(Command::Admit { firing: None, .. })
            )
        {
            turn.replies.push_back(Event::Admitted {
                firing: None,
                attempt: 0,
                decision: Admission::Block("cancelled".to_owned()),
            });
        }
        for command in out.commands.drain(..) {
            turn.command(&mut active, command)?;
        }
        if turn.save.records.len() + turn.replies.len() > limits::MAX_LOG_RECORDS {
            return Err(invalid("turn event limit exceeded"));
        }
    }
    for step in &turn.save.steps {
        if let Some(cost) = turn.reservations.get(&(step.firing, step.attempt)) {
            turn.save.reserve += cost;
        }
    }
    active.records_since_snapshot += turn.save.records.len();
    if active.records_since_snapshot >= limits::MAX_SNAPSHOT_RECORDS
        || active.bytes_since_snapshot >= limits::MAX_SNAPSHOT_BYTES
    {
        turn.save.snapshot = Some(
            active
                .state
                .snapshot()
                .map_err(|_| invalid("invalid flow snapshot"))?,
        );
        active.records_since_snapshot = 0;
        active.bytes_since_snapshot = 0;
    }
    Ok(Pending {
        active,
        save: turn.save,
        local: turn.local,
    })
}

fn free_capacity(state: &State) -> usize {
    let started = owed(state)
        .iter()
        .filter(|command| matches!(command, Command::Start { .. }))
        .count();
    let running = started.saturating_add(state.pending_starts().len());
    limits::MAX_RUNNING_STEPS.saturating_sub(running)
}

fn capacity_bound(kind: &str) -> bool {
    matches!(kind, "process" | "judge" | "noop" | "ask" | "workflow")
}

impl<P: Policy> Turn<'_, P> {
    fn readmit(&mut self, active: &mut Active) -> Result<(), Error> {
        self.view.capacity = free_capacity(&active.state);
        let waiting: Vec<Command> = owed(&active.state)
            .into_iter()
            .filter(|command| match command {
                Command::Admit {
                    firing: Some(id), ..
                } => active.state.attempt(*id).is_some_and(|(node, _)| {
                    active
                        .state
                        .live()
                        .graph()
                        .nodes
                        .get(node.as_usize())
                        .is_some_and(|step| capacity_bound(&step.kind))
                }),
                _ => false,
            })
            .take(self.view.capacity)
            .collect();
        for command in waiting {
            self.command(active, command)?;
        }
        Ok(())
    }

    fn command(&mut self, active: &mut Active, command: Command) -> Result<(), Error> {
        match command {
            Command::Admit { firing, attempt } => {
                let node = firing
                    .map(|id| {
                        active
                            .state
                            .attempt(id)
                            .filter(|(_, current)| *current == attempt)
                            .map(|(node, _)| node)
                            .ok_or_else(|| invalid("invalid admission attempt"))
                    })
                    .transpose()?;
                let kind = node.map(|id| {
                    active.state.live().graph().nodes[id.as_usize()]
                        .kind
                        .to_owned()
                });
                let request = AdmitRequest {
                    firing,
                    attempt,
                    node,
                    kind,
                };
                let reply = self.policy.admit(&self.view, &request);
                if let Reply::Now {
                    event:
                        Event::Admitted {
                            decision: Admission::Admit,
                            ..
                        },
                    reserve: 1..,
                } = &reply
                    && let Some(node) = node
                {
                    let scope = active.state.live().graph().nodes[node.as_usize()].scope;
                    self.acquire(active, scope)?;
                    if self.acquiring.contains(&scope) {
                        return Ok(());
                    }
                }
                self.decide(reply, firing, attempt, Some(&request))?;
            }
            Command::Resolve {
                firing,
                attempt,
                groups,
                restart_allowed,
            } => {
                let request = RouteRequest {
                    firing,
                    attempt,
                    groups,
                    restart_allowed,
                };
                let reply = self.policy.route(&self.view, &request);
                self.decide(reply, Some(firing), attempt, None)?;
            }
            Command::Acquire(scope) => self.acquire(active, scope)?,
            Command::Release(scope) => self.release(active, scope)?,
            Command::Start { scope, .. } => {
                self.acquire(active, scope)?;
                self.pending.push(command);
            }
            Command::Retry {
                firing,
                attempt,
                delay_ms,
            } => {
                self.retry(&active.state, firing, attempt, delay_ms)?;
            }
            Command::Control { firing, control } => self.control(&active.state, firing, control)?,
            Command::Finish {
                status, restart, ..
            } => self.finish(active, status, restart)?,
        }
        Ok(())
    }

    fn decide(
        &mut self,
        reply: Reply,
        firing: Option<FiringId>,
        attempt: u32,
        admission: Option<&AdmitRequest>,
    ) -> Result<(), Error> {
        let Reply::Now { event, reserve } = reply else {
            return Ok(());
        };
        if reserve < 0 || reserve > self.view.remaining || (reserve > 0 && !self.view.approved) {
            return Err(invalid("unapproved policy reservation"));
        }
        match (&event, admission) {
            (
                Event::Admitted {
                    firing: id,
                    attempt: number,
                    decision,
                },
                Some(request),
            ) if *id == firing && *number == attempt => {
                if matches!(decision, Admission::Admit) {
                    match request.kind.as_deref() {
                        Some("model") if reserve == 0 => {
                            return Err(invalid("missing model reservation"));
                        }
                        Some("publish") if !self.view.approved => {
                            return Err(invalid("unapproved publish"));
                        }
                        _ => {}
                    }
                    if firing.is_some() {
                        if self.view.capacity == 0 {
                            return Ok(());
                        }
                        self.view.capacity -= 1;
                    }
                } else if reserve != 0 {
                    return Err(invalid("unexpected admission reservation"));
                }
            }
            (
                Event::Routed {
                    firing: id,
                    attempt: number,
                    ..
                },
                None,
            ) if Some(*id) == firing && *number == attempt => {}
            _ => return Err(invalid("mismatched policy decision")),
        }
        let check = match &event {
            Event::Admitted { decision, .. } => !matches!(decision, Admission::Admit),
            Event::Routed { choices, .. } => choices.iter().any(|choice| choice.reason.is_some()),
            _ => false,
        };
        if check
            && !steps::results::safe(
                &serde_json::to_value(&event).map_err(|_| invalid("invalid policy decision"))?,
            )
        {
            return Err(invalid("unsafe policy decision"));
        }
        self.view.remaining -= reserve;
        if let (Some(id), Some(_), 1..) = (firing, admission, reserve) {
            let attempt =
                i32::try_from(attempt).map_err(|_| invalid("invalid admission attempt"))?;
            self.reservations
                .insert((i64::from(id.get()), attempt), reserve);
        } else {
            self.save.reserve += reserve;
        }
        self.replies.push_back(event);
        Ok(())
    }

    fn finish(
        &mut self,
        active: &mut Active,
        status: RunStatus,
        restart: Option<NodeId>,
    ) -> Result<(), Error> {
        self.save.steps.clear();
        self.save.local.clear();
        self.save.timers.clear();
        self.save.scopes.clear();
        self.local.clear();
        active.spaces.clear();
        if let Some(entry) = restart {
            let execution = u32::try_from(active.lease.execution)
                .ok()
                .and_then(|current| current.checked_add(1))
                .filter(|next| {
                    usize::try_from(*next).is_ok_and(|value| value < limits::MAX_EXECUTIONS)
                })
                .ok_or_else(|| invalid("execution limit exceeded"))?;
            let context = active
                .state
                .live()
                .graph()
                .merge_context(&std::mem::take(&mut active.context));
            let max_executions = u32::try_from(limits::MAX_EXECUTIONS)
                .map_err(|_| invalid("invalid execution limit"))?;
            let event = Event::Started {
                context: Rc::new(context),
                entry: Some(entry),
                execution,
                max_executions,
            };
            let body = serde_json::to_string(&event).map_err(|_| invalid("invalid restart"))?;
            if body.len() > limits::MAX_PAYLOAD_BYTES {
                return Err(invalid("restart payload too large"));
            }
            self.save.restart = Some(body);
        } else {
            let status = match status {
                RunStatus::Success => "success",
                RunStatus::Failed => "failed",
                RunStatus::Cancelled => "cancelled",
            };
            let outcome = match active.state.live().graph().finish {
                Some(node) => active.state.result_outcome(node),
                None => active
                    .state
                    .completions()
                    .last()
                    .map(|(_, _, _, outcome)| outcome),
            };
            let output = outcome.map_or(&Value::Null, |value| value.output.as_ref());
            let result =
                serde_json::to_string(output).map_err(|_| invalid("invalid run result"))?;
            self.save.finish = Some((status.to_owned(), result));
        }
        Ok(())
    }
}
