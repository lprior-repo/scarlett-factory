mod cursor;
pub mod slice;

use cursor::Cursor;
use scarlett_flow::{
    Command, Event, Out, State, apply,
    check::check_with_host_steps,
    engine::{Admission, Outcome, RunStatus, Status, Target},
    graph::{Edge, EdgeId, Graph, Group, Node, NodeId},
    ids::FiringId,
};
use serde_json::Value;

use crate::flow::owner::{Policy, PolicyView, Reply, RouteRequest, StandardPolicy};

pub fn check(graph: &[Value]) -> Result<(), String> {
    scarlett_core::workflows::engine::validate_graph(graph)
}

struct Ready {
    state: State,
    out: Out,
    firing: FiringId,
    attempt: u32,
    index: usize,
}

pub struct Machine {
    ready: Option<Ready>,
    journal: Cursor,
    status: Option<RunStatus>,
}

impl Machine {
    pub fn start(entries: &[Value]) -> Result<Self, String> {
        check(entries)?;
        let mut graph = Graph {
            nodes: Vec::with_capacity(entries.len()),
            edges: Vec::with_capacity(entries.len() - 1),
            entries: vec![NodeId::new(0)],
            params: Default::default(),
            env: Default::default(),
            ..Graph::default()
        };
        for (index, entry) in entries.iter().enumerate() {
            let mut node = Node::new(format!("operation-{index}"));
            let kind = entry["type"].as_str().ok_or("Missing operation type")?;
            node.kind = if kind == "workflow" { "stored-workflow" } else { kind }.to_owned();
            if index + 1 < entries.len() {
                let id = EdgeId::new(index as u32);
                let mut edge =
                    Edge::new(id, NodeId::new(index as u32), NodeId::new(index as u32 + 1));
                edge.when = Some("success()".into());
                graph.edges.push(edge);
                node.groups.push(Group::first(vec![id]));
            }
            graph.nodes.push(node);
        }
        let checked = check_with_host_steps(graph, |node| {
            matches!(
                node.kind.as_str(),
                "mapping" | "sleep" | "sleepUntil" | "parallel" | "sequence" | "conditional"
                    | "branch" | "foreach" | "loop" | "agent" | "tool" | "stored-workflow" | "suspend"
            )
        })
        .map_err(|issues| format!("Invalid inline workflow: {issues:?}"))?;
        let mut machine = Self {
            ready: None,
            status: None,
            journal: Cursor::new(entries.len()).ok_or("Invalid command count")?,
        };
        machine.drive(
            scarlett_flow::start(checked),
            Out::default(),
            Event::default(),
        )?;
        Ok(machine)
    }

    fn drive(&mut self, mut state: State, mut out: Out, mut event: Event) -> Result<(), String> {
        loop {
            (state, out) = apply(state, event, out);
            if let Some(error) = state.errors().first() {
                return Err(format!("Inline workflow failed: {error:?}"));
            }
            out.commands
                .retain(|command| !matches!(command, Command::Acquire(_) | Command::Release(_)));
            if out.commands.len() != 1 {
                return Err("Expected one inline workflow decision".into());
            }
            event = match out.commands.pop() {
                Some(Command::Admit { firing, attempt }) => Event::Admitted {
                    firing,
                    attempt,
                    decision: Admission::Admit,
                },
                Some(Command::Resolve {
                    firing,
                    attempt,
                    groups,
                    restart_allowed,
                }) => {
                    let request = RouteRequest {
                        firing,
                        attempt,
                        groups,
                        restart_allowed,
                    };
                    match StandardPolicy::default().route(&PolicyView::default(), &request) {
                        Reply::Now { event, .. } => event,
                        Reply::Later => return Err("Inline route requires a decision".into()),
                    }
                }
                Some(Command::Start {
                    firing,
                    attempt,
                    node,
                    ..
                }) => {
                    (state, out) = apply(state, Event::StepStarted { firing, attempt }, out);
                    self.ready = Some(Ready {
                        state,
                        out,
                        firing,
                        attempt,
                        index: node.as_usize(),
                    });
                    return Ok(());
                }
                Some(Command::Finish { status, .. }) => {
                    self.status = Some(status);
                    return Ok(());
                }
                _ => return Err("Unexpected inline workflow decision".into()),
            };
        }
    }

    pub fn next(&self) -> Result<Option<usize>, String> {
        let next = self.ready.as_ref().map(|step| step.index);
        if self.status.is_none() && (next.is_none() || next != self.journal.next()) {
            return Err("Workflow decision disagrees with the journal".into());
        }
        Ok(next)
    }

    pub fn complete(&mut self, index: usize, result: Result<&Value, &Value>) -> Result<(), String> {
        if self.next()? != Some(index) || !self.journal.acknowledge(index) {
            return Err(format!("Command index {index} is not ready."));
        }
        let (status, value) = match result {
            Ok(value) => (Status::Success, value),
            Err(error) => (Status::Failure, error),
        };
        let step = self.ready.take().ok_or("Missing command")?;
        self.drive(
            step.state,
            step.out,
            Event::Finished {
                firing: step.firing,
                attempt: step.attempt,
                outcome: Outcome::new(status, value.clone()),
            },
        )?;
        match (status, self.status) {
            (Status::Success, Some(RunStatus::Success)) if self.journal.next().is_none() => Ok(()),
            (Status::Success, None) if self.next()?.is_some() => Ok(()),
            (Status::Failure, Some(RunStatus::Failed)) => Ok(()),
            _ => Err("Workflow outcome disagrees with the journal".into()),
        }
    }

    pub(super) fn cancel(&mut self) -> Result<(), String> {
        let step = self.ready.take().ok_or("No command to cancel")?;
        let (state, out) = apply(step.state, Event::Kill(Target::Root), step.out);
        self.drive(
            state,
            out,
            Event::Finished {
                firing: step.firing,
                attempt: step.attempt,
                outcome: Outcome::new(Status::Cancelled, Value::Null),
            },
        )?;
        if self.status != Some(RunStatus::Cancelled) {
            return Err("Workflow did not cancel".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Machine;
    use serde_json::json;

    fn graph(size: usize) -> Vec<serde_json::Value> {
        (0..size)
            .map(|index| json!({"type":"sleep", "id":format!("step-{index}"), "duration":0}))
            .collect()
    }

    #[test]
    fn replay_continues_at_first_uncompleted_command() {
        let graph = graph(3);
        let records = [
            json!({"type":"admitted","version":"scarlett-v1","graph":graph,"input":{}}),
            json!({"type":"started","index":0}),
            json!({"type":"completed","index":0,"output":{}}),
            json!({"type":"started","index":1}),
            json!({"type":"completed","index":1,"output":{}}),
        ];
        let (machine, _) = crate::workflow::replay::restore(&records).expect("replay prefix");
        assert_eq!(machine.next().expect("next command"), Some(2));
    }

    #[test]
    fn rejected_acknowledgement_preserves_continuation() {
        let graph = graph(2);
        let mut machine = Machine::start(&graph).expect("machine starts");
        assert!(machine.complete(1, Ok(&json!(null))).is_err());
        assert_eq!(machine.next().expect("next command"), Some(0));
        machine
            .complete(0, Ok(&json!(null)))
            .expect("first command");
        assert_eq!(machine.next().expect("next command"), Some(1));
    }
}
