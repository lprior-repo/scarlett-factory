use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveEvent {
    ToolSuspended { tool_call_id: String },
    ToolSuspensionCancelled { tool_call_id: String },
    AgentEnd { suspended: bool },
    RunMayHaveChanged,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSuspension {
    pub tool_call_id: String,
    pub tool_name: String,
}

pub trait LiveSession {
    fn id(&self) -> &str;
    fn is_running(&self) -> bool;
    fn thread_id(&self) -> Option<String>;
    fn project_id(&self) -> Option<String>;
    fn pending_suspensions(&self) -> Vec<PendingSuspension>;
}

impl<S: LiveSession + ?Sized> LiveSession for std::sync::Arc<S> {
    fn id(&self) -> &str {
        (**self).id()
    }
    fn is_running(&self) -> bool {
        (**self).is_running()
    }
    fn thread_id(&self) -> Option<String> {
        (**self).thread_id()
    }
    fn project_id(&self) -> Option<String> {
        (**self).project_id()
    }
    fn pending_suspensions(&self) -> Vec<PendingSuspension> {
        (**self).pending_suspensions()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parked {
    pub tool_name: String,
    pub suspended_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParkedSession {
    pub session_id: String,
    pub run: Parked,
}

struct Tracked<S> {
    session: S,
    seen_at: u64,
    suspended_at: HashMap<String, u64>,
    generation: u64,
}

pub struct LiveSessions<S> {
    entries: Vec<(String, Tracked<S>)>,
    last_park_stamp: u64,
    next_generation: u64,
}

impl<S> Default for LiveSessions<S> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            last_park_stamp: 0,
            next_generation: 0,
        }
    }
}

impl<S: LiveSession> LiveSessions<S> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn track(&mut self, session: S, now_ms: u64) {
        let id = session.id().to_owned();
        let generation = self.next_generation;
        self.next_generation += 1;
        let tracked = Tracked {
            session,
            seen_at: now_ms,
            suspended_at: HashMap::new(),
            generation,
        };
        match self.entries.iter_mut().find(|(key, _)| *key == id) {
            Some(entry) => entry.1 = tracked,
            None => self.entries.push((id, tracked)),
        }
    }

    pub fn session(&self, session_id: &str) -> Option<&S> {
        let index = self.position(session_id)?;
        Some(&self.entries[index].1.session)
    }

    pub fn session_mut(&mut self, session_id: &str) -> Option<&mut S> {
        let index = self.position(session_id)?;
        Some(&mut self.entries[index].1.session)
    }

    pub fn generation(&self, session_id: &str) -> Option<u64> {
        let index = self.position(session_id)?;
        Some(self.entries[index].1.generation)
    }

    pub fn untrack_generation(&mut self, session_id: &str, generation: u64) -> Option<S> {
        let index = self.position(session_id)?;
        if self.entries[index].1.generation != generation {
            return None;
        }
        Some(self.entries.remove(index).1.session)
    }

    pub fn untrack(&mut self, session_id: &str) -> Option<S> {
        let index = self.position(session_id)?;
        Some(self.entries.remove(index).1.session)
    }

    pub fn on_event(&mut self, session_id: &str, event: &LiveEvent, now_ms: u64) -> bool {
        let Some(index) = self.position(session_id) else {
            return false;
        };
        match event {
            LiveEvent::ToolSuspended { tool_call_id } => {
                let stamp = self.next_park_stamp(now_ms);
                self.entries[index]
                    .1
                    .suspended_at
                    .insert(tool_call_id.clone(), stamp);
            }
            LiveEvent::ToolSuspensionCancelled { tool_call_id } => {
                self.entries[index].1.suspended_at.remove(tool_call_id);
            }
            LiveEvent::AgentEnd { suspended: false } => {
                self.entries[index].1.suspended_at.clear();
            }
            LiveEvent::AgentEnd { suspended: true } | LiveEvent::Other => return false,
            LiveEvent::RunMayHaveChanged => {}
        }
        true
    }

    pub fn is_running(&self, session_id: &str) -> bool {
        self.get(session_id)
            .is_some_and(|tracked| tracked.session.is_running())
    }

    pub fn session_on_thread(&self, thread_id: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(_, tracked)| tracked.session.thread_id().as_deref() == Some(thread_id))
            .map(|(id, _)| id.as_str())
    }

    pub fn parked(&self, session_id: &str) -> Option<Parked> {
        let tracked = self.get(session_id)?;
        let mut oldest: Option<Parked> = None;
        for pending in tracked.session.pending_suspensions() {
            let suspended_at = tracked
                .suspended_at
                .get(&pending.tool_call_id)
                .copied()
                .unwrap_or(tracked.seen_at);
            if oldest
                .as_ref()
                .is_none_or(|o| suspended_at < o.suspended_at)
            {
                oldest = Some(Parked {
                    tool_name: pending.tool_name,
                    suspended_at,
                });
            }
        }
        oldest
    }

    pub fn parked_in(&self, project_id: &str) -> Vec<ParkedSession> {
        self.entries
            .iter()
            .filter(|(_, tracked)| tracked.session.project_id().as_deref() == Some(project_id))
            .filter_map(|(id, _)| {
                self.parked(id).map(|run| ParkedSession {
                    session_id: id.clone(),
                    run,
                })
            })
            .collect()
    }

    fn next_park_stamp(&mut self, now_ms: u64) -> u64 {
        self.last_park_stamp = now_ms.max(self.last_park_stamp + 1);
        self.last_park_stamp
    }

    fn position(&self, session_id: &str) -> Option<usize> {
        self.entries.iter().position(|(id, _)| id == session_id)
    }

    fn get(&self, session_id: &str) -> Option<&Tracked<S>> {
        self.entries
            .iter()
            .find(|(id, _)| id == session_id)
            .map(|(_, tracked)| tracked)
    }
}
