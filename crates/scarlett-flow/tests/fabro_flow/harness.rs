use scarlett_flow::engine::{
    Admission, Choice, ErrorKind, Outcome, Proposal, RunStatus, Status, Target,
};
use scarlett_flow::graph::{NodeId, Rule};
use scarlett_flow::{
    CheckedGraph, Command, Event, Out, Record, State, apply, catch_up, owed, replay, start, yaml,
};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

const EVENT_BUDGET: usize = 20_000;

#[derive(Clone)]
pub struct Reply {
    pub status: Status,
    pub output: Option<Value>,
    pub class: Option<&'static str>,
}

impl Reply {
    pub fn ok(output: Value) -> Self {
        Self {
            status: Status::Success,
            output: Some(output),
            class: None,
        }
    }
    pub fn status(status: Status) -> Self {
        Self {
            status,
            output: None,
            class: None,
        }
    }
    pub fn class(status: Status, class: &'static str) -> Self {
        Self {
            status,
            output: None,
            class: Some(class),
        }
    }
}

#[derive(Default)]
pub struct Script {
    replies: BTreeMap<String, Vec<Reply>>,
    pub cancel_after_starts: Option<usize>,
}

impl Script {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn node(mut self, name: &str, replies: Vec<Reply>) -> Self {
        self.replies.insert(name.to_owned(), replies);
        self
    }
    pub fn cancel_after(mut self, starts: usize) -> Self {
        self.cancel_after_starts = Some(starts);
        self
    }
}

pub struct Execution {
    pub state: State,
    pub log: Vec<Record>,
    pub starts: Vec<(String, u32)>,
    pub retries: Vec<(String, u32, u64)>,
    pub finish: Option<(RunStatus, Option<NodeId>, Vec<String>)>,
}

pub struct Run {
    pub checked: CheckedGraph,
    pub executions: Vec<Execution>,
}

impl Run {
    pub fn last(&self) -> Result<&Execution, Box<dyn std::error::Error>> {
        Ok(self.executions.last().ok_or("no execution")?)
    }

    pub fn node(&self, name: &str) -> Result<NodeId, Box<dyn std::error::Error>> {
        let index = self
            .checked
            .graph()
            .nodes
            .iter()
            .position(|node| node.name == name)
            .ok_or_else(|| format!("no node {name}"))?;
        Ok(NodeId::new(u32::try_from(index)?))
    }

    pub fn output(&self, name: &str) -> Result<Value, Box<dyn std::error::Error>> {
        let result = self.last()?.state.result(self.node(name)?);
        Ok(result
            .ok_or_else(|| format!("{name} never produced a result"))?
            .output
            .as_ref()
            .clone())
    }

    pub fn status_of(&self, name: &str) -> Result<Option<Status>, Box<dyn std::error::Error>> {
        Ok(self
            .last()?
            .state
            .result(self.node(name)?)
            .map(|result| result.status))
    }

    pub fn attempts_of(&self, name: &str) -> Result<Option<u32>, Box<dyn std::error::Error>> {
        Ok(self
            .last()?
            .state
            .result(self.node(name)?)
            .map(|result| result.attempts))
    }

    pub fn order(&self) -> Result<Vec<&str>, Box<dyn std::error::Error>> {
        Ok(self
            .last()?
            .starts
            .iter()
            .map(|(name, _)| name.as_str())
            .collect())
    }

    pub fn ran(&self, name: &str) -> Result<bool, Box<dyn std::error::Error>> {
        Ok(self.order()?.contains(&name))
    }

    pub fn errors(&self) -> Result<&[ErrorKind], Box<dyn std::error::Error>> {
        Ok(self.last()?.state.errors())
    }

    pub fn run_status(&self) -> Result<RunStatus, Box<dyn std::error::Error>> {
        Ok(self.last()?.state.status())
    }
}

pub fn run(source: &str, script: &Script) -> Result<Run, Box<dyn std::error::Error>> {
    run_with(source, script, serde_json::json!({}))
}

pub fn run_with(
    source: &str,
    script: &Script,
    context: Value,
) -> Result<Run, Box<dyn std::error::Error>> {
    let checked = yaml::load(source)?;
    let mut executions: Vec<Execution> = Vec::new();
    let mut firings: BTreeMap<NodeId, u32> = BTreeMap::new();
    let mut entry: Option<NodeId> = None;
    let mut invoked: BTreeMap<String, usize> = BTreeMap::new();
    for index in 0..8_u32 {
        let first = if index == 0 {
            Event::Started {
                context: std::rc::Rc::new(context.clone()),
                entry: None,
                execution: 0,
                max_executions: 8,
            }
        } else {
            Event::StartedWithCounts {
                context: std::rc::Rc::new(context.clone()),
                entry,
                execution: index,
                max_executions: 8,
                prior_firings: firings.clone(),
            }
        };
        let execution = drive(&checked, script, first, &mut firings, &mut invoked)?;
        let restart = execution.finish.as_ref().and_then(|finish| finish.1);
        executions.push(execution);
        match restart {
            Some(node) => entry = Some(node),
            None => break,
        }
    }
    let run = Run {
        checked,
        executions,
    };
    for execution in &run.executions {
        check_replay(&run.checked, execution)?;
    }
    Ok(run)
}

fn check_replay(checked: &CheckedGraph, execution: &Execution) -> TestResult {
    let restored = replay(checked.clone(), &execution.log)?;
    assert!(
        execution.state.snapshot()? == restored.snapshot()?,
        "replay diverged"
    );
    let total = execution.log.len();
    for cut in (1..total).step_by(total.div_ceil(12).max(1)) {
        let (head, tail) = execution.log.split_at(cut);
        let resumed = catch_up(replay(checked.clone(), head)?, tail)?;
        assert!(
            execution.state.snapshot()? == resumed.snapshot()?,
            "resume at {cut} diverged"
        );
    }
    Ok(())
}

fn drive(
    checked: &CheckedGraph,
    script: &Script,
    first: Event,
    firings: &mut BTreeMap<NodeId, u32>,
    invoked: &mut BTreeMap<String, usize>,
) -> Result<Execution, Box<dyn std::error::Error>> {
    let mut state = start(checked.clone());
    let mut queue = VecDeque::from([first]);
    let mut out = Out::default();
    let mut execution = Execution {
        state: start(checked.clone()),
        log: Vec::new(),
        starts: Vec::new(),
        retries: Vec::new(),
        finish: None,
    };
    let mut seen_firings = std::collections::BTreeSet::<u32>::new();
    for _ in 0..EVENT_BUDGET {
        let Some(event) = queue.pop_front() else {
            break;
        };
        (state, out) = apply(state, event, out);
        execution.log.append(&mut out.records);
        for command in out.commands.drain(..) {
            answer(
                &state,
                script,
                command,
                &mut queue,
                &mut execution,
                firings,
                invoked,
                &mut seen_firings,
            )?;
        }
    }
    assert!(queue.is_empty(), "event budget exhausted");
    execution.state = state;
    Ok(execution)
}

#[allow(clippy::too_many_arguments)]
fn answer(
    state: &State,
    script: &Script,
    command: Command,
    queue: &mut VecDeque<Event>,
    execution: &mut Execution,
    firings: &mut BTreeMap<NodeId, u32>,
    invoked: &mut BTreeMap<String, usize>,
    seen: &mut std::collections::BTreeSet<u32>,
) -> TestResult {
    let name_of = |node: NodeId| -> Result<String, Box<dyn std::error::Error>> {
        Ok(state
            .live()
            .graph()
            .nodes
            .get(usize::try_from(node.get())?)
            .ok_or("bad node")?
            .name
            .clone())
    };
    match command {
        Command::Admit { firing, attempt } => queue.push_back(Event::Admitted {
            firing,
            attempt,
            decision: Admission::Admit,
        }),
        Command::Acquire(scope) => queue.push_back(Event::Acquired(scope)),
        Command::Release(_) => (),
        Command::Start {
            firing,
            node,
            attempt,
            config,
            ..
        } => {
            let name = name_of(node)?;
            if seen.insert(firing.get()) {
                *firings.entry(node).or_default() += 1;
            }
            execution.starts.push((name.clone(), attempt));
            queue.push_back(Event::StepStarted { firing, attempt });
            let count = invoked.entry(name.clone()).or_default();
            let replies = script.replies.get(&name);
            let reply = replies.and_then(|all| all.get(*count).or_else(|| all.last()));
            *count += 1;
            let outcome = match reply {
                Some(reply) => {
                    let output = reply
                        .output
                        .clone()
                        .unwrap_or_else(|| config.as_ref().clone());
                    let mut outcome = Outcome::new(reply.status, output);
                    outcome.class = reply.class.map(str::to_owned);
                    outcome
                }
                None => Outcome::new(Status::Success, config.as_ref().clone()),
            };
            queue.push_back(Event::Finished {
                firing,
                attempt,
                outcome,
            });
            if script.cancel_after_starts == Some(execution.starts.len()) {
                queue.push_back(Event::Cancel(Target::Root));
            }
        }
        Command::Resolve {
            firing,
            attempt,
            groups,
            ..
        } => {
            let choices = groups
                .into_iter()
                .map(pick)
                .collect::<Result<Vec<_>, _>>()?;
            queue.push_back(Event::Routed {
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
            let node = execution
                .starts
                .last()
                .map(|(name, _)| name.clone())
                .unwrap_or_default();
            execution.retries.push((node, attempt, delay_ms));
            queue.push_back(Event::Elapsed { firing, attempt });
        }
        Command::Finish {
            status,
            restart,
            never_ran,
        } => {
            let names = never_ran
                .into_iter()
                .map(name_of)
                .collect::<Result<Vec<_>, _>>()?;
            execution.finish = Some((status, restart, names));
        }
        Command::Control { .. } => (),
    }
    Ok(())
}

fn pick(group: Proposal) -> Result<Choice, Box<dyn std::error::Error>> {
    let edge = match group.rule {
        Rule::First => group.candidates.first(),
        Rule::HighestWeight => group
            .candidates
            .iter()
            .rev()
            .max_by_key(|candidate| candidate.weight),
        Rule::LowestRank => group
            .candidates
            .iter()
            .rev()
            .min_by_key(|candidate| candidate.rank.unwrap_or(i64::MAX)),
        Rule::WeightedRandom => return Err("weighted random needs a draw".into()),
    };
    Ok(Choice {
        group: group.group,
        edge: edge.map(|candidate| candidate.edge),
        blocked: false,
        draw: None,
        reason: None,
    })
}

pub fn run_crashing(
    source: &str,
    script: &Script,
    crash_at_record: usize,
) -> Result<Run, Box<dyn std::error::Error>> {
    let checked = yaml::load(source)?;
    let mut firings: BTreeMap<NodeId, u32> = BTreeMap::new();
    let mut invoked: BTreeMap<String, usize> = BTreeMap::new();
    let first = Event::Started {
        context: std::rc::Rc::new(serde_json::json!({})),
        entry: None,
        execution: 0,
        max_executions: 8,
    };
    let execution = drive_crashing(
        &checked,
        script,
        first,
        &mut firings,
        &mut invoked,
        crash_at_record,
    )?;
    check_replay(&checked, &execution)?;
    Ok(Run {
        checked,
        executions: vec![execution],
    })
}

fn drive_crashing(
    checked: &CheckedGraph,
    script: &Script,
    first: Event,
    firings: &mut BTreeMap<NodeId, u32>,
    invoked: &mut BTreeMap<String, usize>,
    crash_at_record: usize,
) -> Result<Execution, Box<dyn std::error::Error>> {
    let mut state = start(checked.clone());
    let mut queue = VecDeque::from([first]);
    let mut out = Out::default();
    let mut execution = Execution {
        state: start(checked.clone()),
        log: Vec::new(),
        starts: Vec::new(),
        retries: Vec::new(),
        finish: None,
    };
    let mut crashed = false;
    let mut seen_firings = std::collections::BTreeSet::<u32>::new();
    for _ in 0..EVENT_BUDGET {
        let Some(event) = queue.pop_front() else {
            break;
        };
        (state, out) = apply(state, event, out);
        execution.log.append(&mut out.records);
        let due: Vec<Command> = if !crashed && execution.log.len() >= crash_at_record {
            crashed = true;
            queue.clear();
            out.commands.clear();
            state = replay(checked.clone(), &execution.log)?;
            owed(&state)
                .into_iter()
                .chain(state.pending_starts())
                .collect()
        } else {
            out.commands.drain(..).collect()
        };
        for command in due {
            answer(
                &state,
                script,
                command,
                &mut queue,
                &mut execution,
                firings,
                invoked,
                &mut seen_firings,
            )?;
        }
    }
    assert!(queue.is_empty(), "event budget exhausted");
    execution.state = state;
    Ok(execution)
}
