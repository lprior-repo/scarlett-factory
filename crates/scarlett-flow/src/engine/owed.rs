use super::*;
use std::borrow::Cow;

fn start_command(state: &State, firing: &Firing) -> Option<Command> {
    let node = state.live.graph().nodes.get(firing.node.as_usize())?;
    Some(Command::Start {
        firing: firing.id,
        node: firing.node,
        attempt: firing.attempt,
        generation: firing.generation,
        scope: node.scope,
        inputs: firing.inputs.to_owned(),
        config: Rc::clone(&firing.config),
    })
}

impl State {
    #[must_use]
    pub fn pending_starts(&self) -> Vec<Command> {
        if self.finished() || self.running == 0 {
            return Vec::new();
        }
        let mut commands = Vec::new();
        let running: Vec<FiringId> = self
            .firings
            .iter()
            .filter(|firing| firing.stage == Stage::Running && !firing.started)
            .map(|firing| firing.id)
            .collect();
        for id in running {
            let Some(firing_item) = self.firing(id) else {
                continue;
            };
            if let Some(command) = start_command(self, firing_item) {
                commands.push(command);
            }
        }
        commands
    }

    #[must_use]
    pub fn attempt(&self, firing: FiringId) -> Option<(NodeId, u32)> {
        let firing_item = self.firing(firing)?;
        Some((firing_item.node, firing_item.attempt))
    }

    #[must_use]
    pub fn awaits_decision(&self, event: &Event) -> bool {
        match event {
            Event::Admitted {
                firing: None,
                attempt,
                ..
            } => self.phase == Phase::Admitting && *attempt == 0,
            Event::Admitted {
                firing: Some(id),
                attempt,
                ..
            } => {
                if self.phase != Phase::Live {
                    return false;
                }
                let Some(firing_item) = self.firing(*id) else {
                    return false;
                };
                firing_item.attempt == *attempt
                    && firing_item.stage == Stage::Admitting
                    && !firing_item.killed
            }
            Event::Routed {
                firing, attempt, ..
            } => {
                if self.phase != Phase::Live {
                    return false;
                }
                let Some(firing_item) = self.firing(*firing) else {
                    return false;
                };
                firing_item.attempt == *attempt
                    && firing_item.stage == Stage::Routing
                    && !firing_item.killed
            }
            Event::Started { .. } => false,
            Event::StartedUnder { .. } => false,
            Event::StartedWithCounts { .. } => false,
            Event::StepStarted { .. } => false,
            Event::Progress { .. } => false,
            Event::Finished { .. } => false,
            Event::Elapsed { .. } => false,
            Event::Cancel(_) => false,
            Event::Kill(_) => false,
            Event::Deliver { .. } => false,
            Event::Acquired(_) => false,
            Event::ScopeFailed(_) => false,
            Event::RejectedPayload => false,
        }
    }
}

fn acquisitions(state: &State) -> Vec<Command> {
    let mut scopes = Cow::Borrowed(state.held.as_slice());
    let running: Vec<usize> = state
        .firings
        .iter()
        .filter(|firing| firing.stage == Stage::Running && !firing.started)
        .map(|firing| firing.node.as_usize())
        .collect();
    for index in running {
        if let Some(node) = state.live.graph().nodes.get(index)
            && let Some(held) = scopes.to_mut().get_mut(node.scope.as_usize())
        {
            *held = true;
        }
    }
    let mut commands = Vec::new();
    for (index, held) in scopes.iter().enumerate() {
        if *held && let Ok(scope_value) = u32::try_from(index) {
            commands.push(Command::Acquire(ScopeId::new(scope_value)));
        }
    }
    commands
}

fn outstanding(state: &State, firing: &Firing) -> Option<Command> {
    match firing.stage {
        Stage::Admitting => {
            if firing.killed {
                return None;
            }
            Some(Command::Admit {
                firing: Some(firing.id),
                attempt: firing.attempt,
            })
        }
        Stage::Running => {
            if !firing.started {
                return None;
            }
            start_command(state, firing)
        }
        Stage::Waiting => {
            if firing.cancelled || firing.killed {
                return None;
            }
            let node = state.live.graph().nodes.get(firing.node.as_usize())?;
            let outcome = firing.outcome.as_ref()?;
            let delay_ms = retry::delay(&node.retry, outcome, firing.attempt)?;
            Some(Command::Retry {
                firing: firing.id,
                attempt: firing.attempt,
                delay_ms,
            })
        }
        Stage::Routing => {
            let next_execution = state.execution.checked_add(1)?;
            Some(Command::Resolve {
                firing: firing.id,
                attempt: firing.attempt,
                groups: firing.groups.to_owned(),
                restart_allowed: next_execution < state.max_executions,
            })
        }
        Stage::Done => None,
    }
}

fn owed_live(state: &State) -> Vec<Command> {
    let mut commands = acquisitions(state);
    let firing_ids: Vec<FiringId> = state.firings.iter().map(|firing| firing.id).collect();
    for id in firing_ids {
        let Some(firing_item) = state.firing(id) else {
            continue;
        };
        if let Some(command) = outstanding(state, firing_item) {
            commands.push(command);
        }
    }
    commands
}

#[must_use]
pub fn owed(state: &State) -> Vec<Command> {
    match state.phase {
        Phase::New | Phase::Finished => Vec::new(),
        Phase::Admitting => vec![Command::Admit {
            firing: None,
            attempt: 0,
        }],
        Phase::Live => owed_live(state)
    }
}
