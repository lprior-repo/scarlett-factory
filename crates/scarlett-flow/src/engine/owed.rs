use super::*;
use std::borrow::Cow;

fn start_command(state: &State, firing: &Firing) -> Command {
    Command::Start {
        firing: firing.id,
        node: firing.node,
        attempt: firing.attempt,
        generation: firing.generation,
        scope: state.live.graph().nodes[firing.node.as_usize()].scope,
        inputs: firing.inputs.to_owned(),
        config: Rc::clone(&firing.config),
    }
}

impl State {
    #[must_use]
    pub fn pending_starts(&self) -> Vec<Command> {
        if self.finished() || self.running == 0 {
            return Vec::new();
        }
        self.firings
            .iter()
            .filter(|firing| firing.stage == Stage::Running && !firing.started)
            .map(|firing| start_command(self, firing))
            .collect()
    }

    #[must_use]
    pub fn attempt(&self, firing: FiringId) -> Option<(NodeId, u32)> {
        self.firing(firing).map(|item| (item.node, item.attempt))
    }

    #[must_use]
    pub fn awaits_decision(&self, event: &Event) -> bool {
        let (id, attempt, stage) = match event {
            Event::Admitted { firing: None, attempt, .. } => {
                return self.phase == Phase::Admitting && *attempt == 0;
            }
            Event::Admitted { firing: Some(id), attempt, .. } => (*id, *attempt, Stage::Admitting),
            Event::Routed { firing, attempt, .. } => (*firing, *attempt, Stage::Routing),
            _ => return false,
        };
        self.phase == Phase::Live && self.firing(id).is_some_and(|f| {
            !f.killed && f.attempt == attempt && f.stage == stage
        })
    }
}

fn acquisitions(state: &State) -> Vec<Command> {
    let mut scopes = Cow::Borrowed(state.held.as_slice());
    for firing in state
        .firings
        .iter()
        .filter(|item| item.stage == Stage::Running)
        .take(state.running)
    {
        if !firing.started {
            let scope = state.live.graph().nodes[firing.node.as_usize()].scope;
            if !scopes[scope.as_usize()] {
                scopes.to_mut()[scope.as_usize()] = true;
            }
        }
    }
    scopes
        .iter()
        .enumerate()
        .filter(|(_, held)| **held)
        .map(|(index, _)| Command::Acquire(ScopeId::new(index as u32)))
        .collect()
}

fn outstanding(state: &State, firing: &Firing) -> Option<Command> {
    let attempt = firing.attempt;
    match firing.stage {
        Stage::Admitting if !firing.killed => Some(Command::Admit {
            firing: Some(firing.id),
            attempt,
        }),
        Stage::Running if firing.started => Some(start_command(state, firing)),
        Stage::Waiting if !firing.cancelled && !firing.killed => {
            let node = &state.live.graph().nodes[firing.node.as_usize()];
            let delay_ms = retry::delay(&node.retry, firing.outcome.as_ref()?, attempt)?;
            Some(Command::Retry {
                firing: firing.id,
                attempt,
                delay_ms,
            })
        }
        Stage::Routing => Some(Command::Resolve {
            firing: firing.id,
            attempt,
            groups: firing.groups.to_owned(),
            restart_allowed: state.execution.saturating_add(1) < state.max_executions,
        }),
        Stage::Admitting | Stage::Running | Stage::Waiting | Stage::Done => None,
    }
}

#[must_use]
pub fn owed(state: &State) -> Vec<Command> {
    match state.phase {
        Phase::New | Phase::Finished => Vec::new(),
        Phase::Admitting => vec![Command::Admit {
            firing: None,
            attempt: 0,
        }],
        Phase::Live => {
            let mut commands = acquisitions(state);
            commands.extend(
                state
                    .firings
                    .iter()
                    .filter_map(|item| outstanding(state, item)),
            );
            commands
        }
    }
}
