use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, State, Status};
use scarlett_flow::{Command, Event, Out, apply, replay, start, yaml};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::error::Error;
use std::rc::Rc;

pub type Res<T = ()> = Result<T, Box<dyn Error>>;

const EVENT_LIMIT: usize = 20_000;
const STATE_KEY: &str = "set_state";

#[derive(Clone, Debug)]
pub enum Fault {
    Always,
    Attempts(Vec<u32>),
    OnValue(Value),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Forward,
    Reverse,
}

#[derive(Clone, Debug)]
pub struct Started {
    pub name: String,
    pub attempt: u32,
    pub generation: u32,
    pub config: Value,
}

pub struct Plan {
    source: String,
    input: Value,
    faults: BTreeMap<String, Fault>,
    children: BTreeMap<String, String>,
    details: BTreeMap<String, (String, Value)>,
    value_details: Vec<(String, Value, String)>,
    order: Order,
}

impl Plan {
    pub fn new(source: &str) -> Self {
        Self {
            source: source.to_owned(),
            input: Value::Null,
            faults: BTreeMap::new(),
            children: BTreeMap::new(),
            details: BTreeMap::new(),
            value_details: Vec::new(),
            order: Order::Forward,
        }
    }

    pub fn detail(mut self, step: &str, message: &str, output: Value) -> Self {
        self.details
            .insert(step.to_owned(), (message.to_owned(), output));
        self
    }

    pub fn detail_on(mut self, step: &str, value: Value, message: &str) -> Self {
        self.value_details
            .push((step.to_owned(), value, message.to_owned()));
        self
    }

    pub fn input(mut self, input: Value) -> Self {
        self.input = input;
        self
    }

    pub fn fault(mut self, step: &str, fault: Fault) -> Self {
        self.faults.insert(step.to_owned(), fault);
        self
    }

    pub fn child(mut self, name: &str, source: &str) -> Self {
        self.children.insert(name.to_owned(), source.to_owned());
        self
    }

    pub fn order(mut self, order: Order) -> Self {
        self.order = order;
        self
    }

    pub fn run(self) -> Res<Report> {
        let mut children = Vec::new();
        let report = self.execute(&self.input, &mut children)?;
        Ok(Report { children, ..report })
    }

    fn execute(&self, input: &Value, children: &mut Vec<(String, Report)>) -> Res<Report> {
        let checked = yaml::load(&self.source)?;
        let mut host = Host::new(self, start(checked.clone()));
        let context = Rc::new(json!({ "input": input }));
        host.events.push_back(Event::Started {
            context,
            entry: None,
            execution: 1,
            max_executions: 1,
        });
        host.drive(children)?;
        let restored = replay(checked, &host.log)?;
        if host.final_state()?.snapshot()? != restored.snapshot()? {
            return Err("replayed snapshot differs from the live run".into());
        }
        host.into_report()
    }
}

struct Pending {
    firing: scarlett_flow::ids::FiringId,
    attempt: u32,
    outcome: Outcome,
}

struct Host<'a> {
    plan: &'a Plan,
    state: Option<State>,
    events: VecDeque<Event>,
    log: Vec<scarlett_flow::Record>,
    pending: Vec<Pending>,
    report: Report,
}

pub struct Report {
    pub status: RunStatus,
    pub result: Option<Value>,
    pub started: Vec<Started>,
    pub finished: Vec<(String, Status, Value)>,
    pub messages: BTreeMap<String, String>,
    pub first_failure: Option<String>,
    pub retry_delays: Vec<u64>,
    pub max_inflight: usize,
    pub never_ran: Vec<String>,
    pub errors: usize,
    pub state: BTreeMap<String, Value>,
    pub children: Vec<(String, Report)>,
    names: Vec<String>,
    outputs: BTreeMap<String, (Status, Value)>,
}

impl<'a> Host<'a> {
    fn new(plan: &'a Plan, state: State) -> Self {
        let names = state
            .live()
            .graph()
            .nodes
            .iter()
            .map(|node| node.name.clone())
            .collect();
        Self {
            plan,
            state: Some(state),
            events: VecDeque::new(),
            log: Vec::new(),
            pending: Vec::new(),
            report: Report {
                status: RunStatus::Failed,
                result: None,
                started: Vec::new(),
                finished: Vec::new(),
                messages: BTreeMap::new(),
                first_failure: None,
                retry_delays: Vec::new(),
                max_inflight: 0,
                never_ran: Vec::new(),
                errors: 0,
                state: BTreeMap::new(),
                children: Vec::new(),
                names,
                outputs: BTreeMap::new(),
            },
        }
    }

    fn drive(&mut self, children: &mut Vec<(String, Report)>) -> Res {
        let mut steps = 0usize;
        let mut out = Out::default();
        let mut state = self.state.take().ok_or("state already taken")?;
        loop {
            while let Some(event) = self.events.pop_front() {
                steps += 1;
                if steps > EVENT_LIMIT {
                    return Err("event limit exceeded".into());
                }
                (state, out) = apply(state, event, out);
                self.log.append(&mut out.records);
                let commands: Vec<Command> = out.commands.drain(..).collect();
                for command in commands {
                    self.handle(&state, command, children)?;
                }
            }
            if self.pending.is_empty() {
                self.state = Some(state);
                break;
            }
            self.report.max_inflight = self.report.max_inflight.max(self.pending.len());
            let mut batch = std::mem::take(&mut self.pending);
            if self.plan.order == Order::Reverse {
                batch.reverse();
            }
            for item in batch {
                self.events.push_back(Event::Finished {
                    firing: item.firing,
                    attempt: item.attempt,
                    outcome: item.outcome,
                });
            }
        }
        Ok(())
    }

    fn handle(&mut self, state: &State, command: Command, children: &mut Vec<(String, Report)>) -> Res {
        match command {
            Command::Admit { firing, attempt } => self.events.push_back(Event::Admitted {
                firing,
                attempt,
                decision: Admission::Admit,
            }),
            Command::Acquire(scope) => self.events.push_back(Event::Acquired(scope)),
            Command::Release(_) => {}
            Command::Start {
                firing,
                node,
                attempt,
                generation,
                config,
                ..
            } => {
                let definition = state
                    .live()
                    .graph()
                    .nodes
                    .get(node.as_usize())
                    .ok_or("started node is not in the live graph")?;
                let name = definition.name.clone();
                let kind = definition.kind.clone();
                self.report.started.push(Started {
                    name: name.clone(),
                    attempt,
                    generation,
                    config: config.as_ref().clone(),
                });
                self.events.push_back(Event::StepStarted { firing, attempt });
                let outcome = self.outcome(&name, &kind, attempt, &config, children)?;
                self.pending.push(Pending {
                    firing,
                    attempt,
                    outcome,
                });
            }
            Command::Resolve {
                firing,
                attempt,
                groups,
                ..
            } => {
                let choices = groups
                    .into_iter()
                    .map(|group| Choice {
                        group: group.group,
                        edge: group.candidates.first().map(|candidate| candidate.edge),
                        blocked: false,
                        draw: None,
                        reason: None,
                    })
                    .collect();
                self.events.push_back(Event::Routed {
                    firing,
                    attempt,
                    choices,
                });
            }
            Command::Retry {
                firing,
                attempt,
                delay_ms,
            } => {
                self.report.retry_delays.push(delay_ms);
                self.events.push_back(Event::Elapsed { firing, attempt });
            }
            Command::Finish {
                status, never_ran, ..
            } => {
                self.report.status = status;
                self.report.never_ran = never_ran
                    .iter()
                    .map(|id| {
                        state
                            .live()
                            .graph()
                            .nodes
                            .get(id.as_usize())
                            .map_or_else(|| format!("#{}", id.as_usize()), |n| n.name.clone())
                    })
                    .collect();
            }
            other @ Command::Control { .. } => {
                return Err(format!("unexpected command {other:?}").into());
            }
        }
        Ok(())
    }

    fn outcome(
        &self,
        name: &str,
        kind: &str,
        attempt: u32,
        config: &Rc<Value>,
        children: &mut Vec<(String, Report)>,
    ) -> Res<Outcome> {
        let base = name.split('#').next().unwrap_or(name);
        if let Some(fault) = self.plan.faults.get(base) {
            let fails = match fault {
                Fault::Always => true,
                Fault::Attempts(list) => list.contains(&attempt),
                Fault::OnValue(value) => ["item", "v", "input"]
                    .iter()
                    .any(|key| config.get(*key) == Some(value)),
            };
            if fails {
                let per_value = self.plan.value_details.iter().find(|(step, value, _)| {
                    step == base
                        && ["item", "v", "input"]
                            .iter()
                            .any(|key| config.get(*key) == Some(value))
                });
                let (message, output) = match per_value {
                    Some((_, _, message)) => (message.clone(), json!({"error": name})),
                    None => self.plan.details.get(base).cloned().unwrap_or_else(|| {
                        (format!("{name} failed"), json!({"error": name}))
                    }),
                };
                let mut outcome = Outcome::new(Status::Failure, output);
                outcome.message = Some(message);
                return Ok(outcome);
            }
        }
        if kind == "workflow" {
            return self.child(config, children);
        }
        let mut outcome = Outcome::new(Status::Success, Value::Null);
        match config.as_ref() {
            Value::Object(fields) if fields.contains_key(STATE_KEY) => {
                let mut output = fields.clone();
                if let Some(Value::Object(state)) = output.remove(STATE_KEY) {
                    outcome.kv = state.into_iter().collect();
                }
                outcome.output = Rc::new(Value::Object(output));
            }
            _ => outcome.output = Rc::clone(config),
        }
        Ok(outcome)
    }

    fn child(&self, config: &Value, children: &mut Vec<(String, Report)>) -> Res<Outcome> {
        let name = config
            .get("workflow")
            .and_then(Value::as_str)
            .ok_or("workflow step without a name")?;
        let source = self
            .plan
            .children
            .get(name)
            .ok_or_else(|| format!("unknown child workflow {name}"))?;
        let child_plan = Plan {
            source: source.clone(),
            input: Value::Null,
            faults: self.plan.faults.clone(),
            children: self.plan.children.clone(),
            details: self.plan.details.clone(),
            value_details: self.plan.value_details.clone(),
            order: self.plan.order,
        };
        let input = config.get("input").cloned().unwrap_or(Value::Null);
        let report = child_plan.execute(&input, children)?;
        let outcome = if report.status == RunStatus::Success {
            Outcome::new(Status::Success, report.result.clone().unwrap_or(Value::Null))
        } else {
            let mut failed = Outcome::new(Status::Failure, json!({"error": name}));
            failed.message = Some(format!("child workflow {name} failed"));
            failed
        };
        children.push((name.to_owned(), report));
        Ok(outcome)
    }

    fn final_state(&self) -> Res<&State> {
        Ok(self.state.as_ref().ok_or("run did not finish")?)
    }

    fn into_report(mut self) -> Res<Report> {
        let state = self.state.take().ok_or("run did not finish")?;
        let graph = state.live().graph();
        let finish = graph.finish;
        for (index, node) in graph.nodes.iter().enumerate() {
            let id = scarlett_flow::graph::NodeId::new(u32::try_from(index).unwrap_or(u32::MAX));
            if let Some(result) = state.result(id) {
                self.report
                    .outputs
                    .insert(node.name.clone(), (result.status, result.output.as_ref().clone()));
            }
        }
        for (node, _, _, outcome) in state.completions() {
            if let Some(message) = &outcome.message {
                let label = graph
                    .nodes
                    .get(node.as_usize())
                    .map_or_else(String::new, |n| n.name.clone());
                self.report.messages.insert(label, message.clone());
            }
            self.report.finished.push((
                graph
                    .nodes
                    .get(node.as_usize())
                    .map_or_else(|| format!("#{}", node.as_usize()), |n| n.name.clone()),
                outcome.status,
                outcome.output.as_ref().clone(),
            ));
        }
        self.report.result = finish.and_then(|node| {
            state
                .result(node)
                .map(|result| result.output.as_ref().clone())
        });
        self.report.first_failure = state
            .completions()
            .find(|(_, _, _, outcome)| outcome.status == Status::Failure)
            .and_then(|(_, _, _, outcome)| outcome.message.clone());
        self.report.errors = state.errors().len();
        self.report.state = state.kv().clone();
        if state.finished() {
            self.report.status = state.status();
        }
        Ok(self.report)
    }
}

impl Report {
    pub fn ran(&self, name: &str) -> bool {
        self.started.iter().any(|entry| entry.name == name)
    }

    pub fn count(&self, name: &str) -> usize {
        self.started.iter().filter(|entry| entry.name == name).count()
    }

    pub fn order(&self) -> Vec<&str> {
        self.started.iter().map(|entry| entry.name.as_str()).collect()
    }

    pub fn configs(&self, name: &str) -> Vec<Value> {
        self.started
            .iter()
            .filter(|entry| entry.name == name)
            .map(|entry| entry.config.clone())
            .collect()
    }

    pub fn output(&self, name: &str) -> Option<&Value> {
        self.outputs.get(name).map(|(_, value)| value)
    }

    pub fn status_of(&self, name: &str) -> Option<Status> {
        self.outputs.get(name).map(|(status, _)| *status)
    }
}
