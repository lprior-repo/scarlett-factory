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
    capacity_known: bool,
    released: bool,
    reservations: BTreeMap<(i64, i32), i64>,
    save: Save,
    local: Vec<(StepKey, Job)>,
    replies: VecDeque<Event>,
    pending: Vec<Command>,
    acquiring: BTreeSet<ScopeId>,
    running: BTreeSet<FiringId>,
    held: bool,
}

const MAX_TURN_ITERATIONS: usize = limits::MAX_LOG_RECORDS;
const MAX_SAVE_TIMERS: usize = 3 * limits::MAX_RUNNING_STEPS;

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
    let mut drive = Drive::new(&active, ready, policy, view);
    active.readmit = false;
    for _ in 0..MAX_TURN_ITERATIONS {
        match drive.next_event(&mut active)? {
            Next::Done => return drive.finish(active),
            Next::Skip => {}
            Next::Event(event) => active = drive.apply_event(active, event)?,
        }
    }
    Err(invalid("turn iteration limit exceeded"))
}

enum Next {
    Done,
    Skip,
    Event(Event),
}

struct Drive<'a, P> {
    turn: Turn<'a, P>,
    inputs: VecDeque<Event>,
    recheck: std::collections::btree_set::IntoIter<(FiringId, u32)>,
    out: Out,
}

impl<'a, P: Policy> Drive<'a, P> {
    fn new(active: &Active, ready: Ready, policy: &'a P, view: &PolicyView) -> Self {
        let pending = active.state.pending_starts();
        let acquiring = pending
            .iter()
            .filter_map(|command| match command {
                Command::Start { scope, .. } => Some(*scope),
                _ => None,
            })
            .chain(active.acquiring.iter().map(|scope| ScopeId::new(*scope)))
            .collect();
        let turn = Turn {
            policy,
            view: PolicyView {
                project: String::from(view.project.as_str()),
                approved: view.approved,
                remaining: view.remaining,
                capacity: view.capacity,
            },
            capacity_known: false,
            released: active.readmit || ready.released,
            held: ready.held,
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
        Self {
            turn,
            inputs: ready.events.into(),
            recheck: ready.recheck.into_iter(),
            out: Out::default(),
        }
    }

    fn current(active: &Active, event: Event) -> Next {
        let stale = matches!(event, Event::Admitted { .. } | Event::Routed { .. })
            && !active.state.awaits_decision(&event);
        if stale {
            Next::Skip
        } else {
            Next::Event(event)
        }
    }

    fn next_event(&mut self, active: &mut Active) -> Result<Next, Error> {
        let incoming_stop = matches!(self.inputs.front(), Some(Event::Cancel(_) | Event::Kill(_)));
        let event = if active.state.finished() || incoming_stop {
            self.inputs.pop_front()
        } else {
            self.turn
                .replies
                .pop_front()
                .or_else(|| self.inputs.pop_front())
        };
        if let Some(event) = event {
            return Ok(Self::current(active, event));
        }
        if active.state.finished() {
            return Ok(Next::Done);
        }
        if let Some((id, attempt)) = self.recheck.next() {
            let firing = Some(id);
            let decision = Event::Admitted {
                firing,
                attempt,
                decision: Admission::Admit,
            };
            if active.state.awaits_decision(&decision) {
                self.turn
                    .command(active, Command::Admit { firing, attempt })?;
            }
            return Ok(Next::Skip);
        }
        self.turn.dispatch(active)?;
        self.turn.readmit(active)?;
        Ok(self
            .turn
            .replies
            .pop_front()
            .map_or(Next::Done, |event| Self::current(active, event)))
    }

    fn apply_event(&mut self, mut active: Active, event: Event) -> Result<Active, Error> {
        let delivered = match &event {
            Event::Deliver { firing, .. } => Some(*firing),
            _ => None,
        };
        let cancelling = matches!(event, Event::Cancel(Target::Root));
        self.turn.note_release(&event);
        self.turn.observe(&mut active, &event)?;
        let out = std::mem::take(&mut self.out);
        (active.state, self.out) = apply(active.state, event, out);
        self.save_records(&mut active)?;
        let controlled = self
            .out
            .commands
            .iter()
            .any(|cmd| matches!(cmd, Command::Control { .. }));
        if delivered.is_some() || controlled {
            self.turn.refresh_running(&active.state);
        }
        self.settle_ask(&active.state, delivered);
        self.settle_cancel(&active.state, cancelling);
        for command in self.out.commands.drain(..) {
            self.turn.command(&mut active, command)?;
        }
        if self.turn.save.records.len() + self.turn.replies.len() > limits::MAX_LOG_RECORDS {
            return Err(invalid("turn event limit exceeded"));
        }
        Ok(active)
    }

    fn save_records(&mut self, active: &mut Active) -> Result<(), Error> {
        for record in &self.out.records {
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
            self.turn.save.records.push(encoded);
        }
        Ok(())
    }

    fn settle_ask(&mut self, state: &State, delivered: Option<FiringId>) {
        if let Some(firing) = delivered
            && self.out.commands.is_empty()
            && let Some((node, attempt)) = state.attempt(firing)
            && state
                .live()
                .graph()
                .nodes
                .get(node.as_usize())
                .is_some_and(|step| step.kind == "ask")
            && self.turn.running.contains(&firing)
        {
            self.turn.cancelled(firing, attempt);
        }
    }

    fn settle_cancel(&mut self, state: &State, cancelling: bool) {
        if cancelling
            && self.out.commands.is_empty()
            && matches!(
                owed(state).first(),
                Some(Command::Admit { firing: None, .. })
            )
        {
            self.turn.replies.push_back(Event::Admitted {
                firing: None,
                attempt: 0,
                decision: Admission::Block(String::from("cancelled")),
            });
        }
    }

    fn finish(mut self, mut active: Active) -> Result<Pending, Error> {
        for step in &self.turn.save.steps {
            if let Some(cost) = self.turn.reservations.get(&(step.firing, step.attempt)) {
                self.turn.save.reserve += cost;
                self.turn.save.reservations.push((
                    step.firing,
                    step.attempt,
                    *cost,
                ));
            }
        }
        snapshot_if_due(&mut active, &mut self.turn.save)?;
        Ok(Pending {
            active,
            save: self.turn.save,
            local: self.turn.local,
        })
    }
}

fn snapshot_if_due(active: &mut Active, save: &mut Save) -> Result<(), Error> {
    active.records_since_snapshot += save.records.len();
    if active.records_since_snapshot >= limits::MAX_SNAPSHOT_RECORDS
        || active.bytes_since_snapshot >= limits::MAX_SNAPSHOT_BYTES
    {
        save.snapshot = Some(
            active
                .state
                .snapshot()
                .map_err(|_| invalid("invalid flow snapshot"))?,
        );
        active.records_since_snapshot = 0;
        active.bytes_since_snapshot = 0;
    }
    Ok(())
}

fn running_steps(state: &State) -> usize {
    let started = owed(state)
        .iter()
        .filter(|command| matches!(command, Command::Start { .. }))
        .count();
    started.saturating_add(state.pending_starts().len())
}

impl<P: Policy> Turn<'_, P> {
    fn refresh_running(&mut self, state: &State) {
        self.running.clear();
        self.running
            .extend(owed(state).into_iter().filter_map(|cmd| match cmd {
                Command::Start { firing, .. } => Some(firing),
                _ => None,
            }));
    }

    fn ask_admit(&mut self, state: &State, request: &AdmitRequest) -> Reply {
        if request.firing.is_some() {
            self.ensure_capacity(state);
        }
        self.policy.admit(&self.view, request)
    }

    fn note_release(&mut self, event: &Event) {
        self.released |= matches!(
            event,
            Event::Finished { .. }
                | Event::Elapsed { .. }
                | Event::Cancel(_)
                | Event::Kill(_)
                | Event::Deliver { .. }
                | Event::ScopeFailed(_)
        );
    }

    fn ensure_capacity(&mut self, state: &State) {
        if !self.capacity_known {
            self.capacity_known = true;
            self.view.capacity = limits::MAX_RUNNING_STEPS
                .saturating_sub(running_steps(state))
                .saturating_sub(self.save.timers.len().div_ceil(3));
        }
    }

    fn readmit(&mut self, active: &mut Active) -> Result<(), Error> {
        if !self.released || !self.replies.is_empty() {
            return Ok(());
        }
        self.released = false;
        if self.held {
            return Ok(());
        }
        self.capacity_known = true;
        let mut waiting = Vec::new();
        let mut started = 0usize;
        for command in owed(&active.state) {
            match command {
                Command::Admit {
                    firing: Some(_), ..
                } => waiting.push(command),
                Command::Start { .. } => started += 1,
                _ => {}
            }
        }
        if waiting.is_empty() {
            return Ok(());
        }
        let running = started.saturating_add(active.state.pending_starts().len());
        let free = limits::MAX_RUNNING_STEPS.saturating_sub(running);
        let headroom = MAX_SAVE_TIMERS
            .saturating_sub(self.save.timers.len()) / 3;
        let headroom = headroom.saturating_sub(self.pending.len());
        self.view.capacity = free.min(headroom);
        active.readmit |= headroom < free;
        for command in waiting {
            if self.view.capacity == 0 {
                break;
            }
            self.command(active, command)?;
        }
        Ok(())
    }

    fn command(&mut self, active: &mut Active, command: Command) -> Result<(), Error> {
        match command {
            Command::Admit {
                firing: Some(_), ..
            } if self.held => {}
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
                let reply = self.ask_admit(&active.state, &request);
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
        active.acquiring.clear();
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
            let event = Event::started(
                active.state.rules(),
                Rc::new(context),
                Some(entry),
                execution,
                max_executions,
            );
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
            let result = if status == "cancelled" && self.save.fired.iter().any(|(_, _, kind)| kind == "run_stall") {
                String::from(r#"{"reason":"run_inactivity_timeout"}"#)
            } else {
                serde_json::to_string(output).map_err(|_| invalid("invalid run result"))?
            };
            self.save.finish = Some((status.to_owned(), result));
        }
        Ok(())
    }
}
