//! Port of `session/live-sessions.js`: the registry of sessions this process has
//! materialized, with each one's parked tool and running state.
//!
//! Membership comes from the host's create/delete notifications. Whether a session is
//! running or parked is read from the session itself, never tracked here. Only the
//! moment each suspension arrived is kept, since the session does not date them.

use std::collections::HashMap;

/// A session event, reduced to what the registry reacts to. The host maps the
/// session's raw event stream onto these variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveEvent {
    ToolSuspended {
        tool_call_id: String,
    },
    ToolSuspensionCancelled {
        tool_call_id: String,
    },
    /// `suspended` is `reason === "suspended"`; any other reason ends the run.
    AgentEnd {
        suspended: bool,
    },
    /// `agent_start`, `thread_changed`, `thread_created` or `thread_deleted`.
    RunMayHaveChanged,
    Other,
}

/// One suspension a session is holding open, in the session's own order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSuspension {
    pub tool_call_id: String,
    pub tool_name: String,
}

/// The read surface of a materialized session that the registry needs.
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

/// The tool a session is parked on: the oldest pending suspension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parked {
    pub tool_name: String,
    pub suspended_at: u64,
}

/// A parked session of one project.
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

/// Tracked sessions in the order they were first tracked, which `session_on_thread`
/// relies on when two sessions share a thread.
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

    /// Track a session created at `now_ms`. Tracking an id already held replaces it in place.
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

    /// The tracked session by id, or `None` when no live session has that id.
    pub fn session(&self, session_id: &str) -> Option<&S> {
        let index = self.position(session_id)?;
        Some(&self.entries[index].1.session)
    }

    /// The tracked session, for the host to drive. Its reads go through the registry.
    pub fn session_mut(&mut self, session_id: &str) -> Option<&mut S> {
        let index = self.position(session_id)?;
        Some(&mut self.entries[index].1.session)
    }

    /// The generation of the tracked session under this id. A deletion captures it before it
    /// awaits, so that it removes only the session it started with.
    pub fn generation(&self, session_id: &str) -> Option<u64> {
        let index = self.position(session_id)?;
        Some(self.entries[index].1.generation)
    }

    /// Stop tracking the session if it still has this generation, and return it. A session
    /// tracked over the same id since then stays.
    pub fn untrack_generation(&mut self, session_id: &str, generation: u64) -> Option<S> {
        let index = self.position(session_id)?;
        if self.entries[index].1.generation != generation {
            return None;
        }
        Some(self.entries.remove(index).1.session)
    }

    /// Stop tracking a deleted session and return it.
    pub fn untrack(&mut self, session_id: &str) -> Option<S> {
        let index = self.position(session_id)?;
        Some(self.entries.remove(index).1.session)
    }

    /// Apply one session event and report whether run listeners should re-read.
    /// Events for untracked sessions are ignored.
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

    /// Whether the session has an agent run in flight right now.
    pub fn is_running(&self, session_id: &str) -> bool {
        self.get(session_id)
            .is_some_and(|tracked| tracked.session.is_running())
    }

    /// The session on this thread now: a run always lies on its session's current thread.
    pub fn session_on_thread(&self, thread_id: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(_, tracked)| tracked.session.thread_id().as_deref() == Some(thread_id))
            .map(|(id, _)| id.as_str())
    }

    /// The tool the session is parked on, oldest first, or `None` when no answer is owed.
    /// A suspension without a recorded moment is dated to when the session was tracked.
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

    /// Every parked session of a project, in tracking order.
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

    /// Strictly increasing per registry: two suspensions in one millisecond must not share a stamp.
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
