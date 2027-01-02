use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::broadcast;

use super::super::{ListOrder, ProjectedSession, RunSessionMetadata, Scope, SessionEvent, Ulid, project_session};
use super::{
    ControllerReplay, LEASE_STALE, LeaseClaim, LeaseFencing, LiveEvent, MAX_CONTROLLER_EVENTS,
    PendingControllerEvent, SessionStore, StoreError, TERMINAL_EVENTS,
};

#[derive(Clone)]
struct MemoryLease {
    turn_id: Ulid,
    owner: String,
    fencing: u64,
    heartbeat: Instant,
}

#[derive(Default)]
struct MemoryControllerJournal {
    pending: std::collections::BTreeMap<u64, serde_json::Value>,
    next_seq: u64,
    terminal: bool,
}

pub struct MemorySessionStore {
    events: Mutex<HashMap<(Arc<str>, Arc<str>, String), Vec<SessionEvent>>>,
    leases: Mutex<HashMap<(Arc<str>, Arc<str>, String), MemoryLease>>,
    controllers: Mutex<HashMap<(Arc<str>, Arc<str>, String, String), MemoryControllerJournal>>,
    live: broadcast::Sender<LiveEvent>,
}

impl MemorySessionStore {
    pub fn new() -> Arc<Self> {
        let (live, _) = broadcast::channel(1024);
        Arc::new(Self {
            events: Mutex::new(HashMap::new()),
            leases: Mutex::new(HashMap::new()),
            controllers: Mutex::new(HashMap::new()),
            live,
        })
    }

    fn lock_events(
        &self,
    ) -> Result<
        std::sync::MutexGuard<'_, HashMap<(Arc<str>, Arc<str>, String), Vec<SessionEvent>>>,
        StoreError,
    > {
        self.events
            .lock()
            .map_err(|_| StoreError::Persistence("session store lock poisoned".to_owned()))
    }

    fn lock_leases(
        &self,
    ) -> Result<
        std::sync::MutexGuard<'_, HashMap<(Arc<str>, Arc<str>, String), MemoryLease>>,
        StoreError,
    > {
        self.leases
            .lock()
            .map_err(|_| StoreError::Persistence("session lease lock poisoned".to_owned()))
    }

    fn key(scope: &Scope, session_id: &Ulid) -> (Arc<str>, Arc<str>, String) {
        (
            scope.org_id.clone(),
            scope.project_id.clone(),
            session_id.to_string(),
        )
    }

    fn publish(&self, scope: &Scope, event: SessionEvent) {
        let _ = self.live.send(LiveEvent {
            scope: scope.clone(),
            event,
        });
    }

    #[cfg(test)]
    pub fn expire_leases_for_test(&self) {
        if let Ok(mut leases) = self.leases.lock() {
            for lease in leases.values_mut() {
                lease.heartbeat = Instant::now() - LEASE_STALE - Duration::from_secs(1);
            }
        }
    }
}

#[async_trait]
impl SessionStore for MemorySessionStore {
    async fn append(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        session_id: &Ulid,
        event: &str,
        properties: serde_json::Value,
        ts: jiff::Timestamp,
    ) -> Result<SessionEvent, StoreError> {
        let mut events = self.lock_events()?;
        let event = push_event(
            &mut events,
            scope,
            session_id,
            run_id,
            event,
            properties,
            ts,
        )?;
        drop(events);
        self.publish(scope, event.clone());
        Ok(event)
    }

    async fn list_from(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        since_seq: u32,
        limit: usize,
    ) -> Result<Vec<SessionEvent>, StoreError> {
        let events = self
            .events
            .lock()
            .map_err(|_| StoreError::Persistence("session store lock poisoned".to_owned()))?;
        Ok(events
            .get(&Self::key(scope, session_id))
            .into_iter()
            .flatten()
            .filter(|event| event.seq >= since_seq)
            .take(limit)
            .cloned()
            .collect())
    }

    async fn project(
        &self,
        scope: &Scope,
        session_id: &Ulid,
    ) -> Result<Option<ProjectedSession>, StoreError> {
        let events = self.lock_events()?;
        Ok(events.get(&Self::key(scope, session_id)).and_then(|events| project_session(events)))
    }

    async fn project_run_page(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        order: ListOrder,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<RunSessionMetadata>, StoreError> {
        let events = self.lock_events()?;
        let count = limit.checked_add(offset).ok_or(StoreError::SequenceExhausted)?;
        let capacity = usize::try_from(count).map_err(|_| StoreError::SequenceExhausted)?;
        let mut page = std::collections::BinaryHeap::new();
        for ((org, project, _), events) in events.iter() {
            if org != &scope.org_id || project != &scope.project_id {
                continue;
            }
            let Some(first) = events.first().filter(|event| &event.run_id == run_id && event.event == "run.session.created") else {
                continue;
            };
            let primary = match order {
                ListOrder::UpdatedDesc => events.last().map_or(first.ts, |event| event.ts),
                ListOrder::CreatedDesc => first.ts,
            };
            let key = (primary, first.ts, &first.session_id);
            page.push((std::cmp::Reverse(key), &first.session_id));
            if page.len() > capacity {
                page.pop();
            }
        }
        let offset = usize::try_from(offset).map_err(|_| StoreError::SequenceExhausted)?;
        Ok(page.into_sorted_vec().into_iter().skip(offset)
            .filter_map(|(_, id)| events.get(&Self::key(scope, id)))
            .filter_map(|events| project_session(events).map(|session| session.record))
            .collect())
    }

    async fn last_seq(&self, scope: &Scope, session_id: &Ulid) -> Result<Option<u32>, StoreError> {
        let events = self
            .events
            .lock()
            .map_err(|_| StoreError::Persistence("session store lock poisoned".to_owned()))?;
        Ok(events
            .get(&Self::key(scope, session_id))
            .and_then(|events| events.last())
            .map(|event| event.seq))
    }

    async fn owner(&self, scope: &Scope, session_id: &Ulid) -> Result<Option<Ulid>, StoreError> {
        let events = self.lock_events()?;
        Ok(events
            .get(&Self::key(scope, session_id))
            .and_then(|events| events.first())
            .filter(|event| event.event == "run.session.created")
            .map(|event| event.run_id.clone()))
    }

    async fn claim_lease(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
    ) -> Result<LeaseClaim, StoreError> {
        let mut leases = self.lock_leases()?;
        let key = Self::key(scope, session_id);
        if let Some(current) = leases.get(&key)
            && current.heartbeat.elapsed() < LEASE_STALE
        {
            return Ok(LeaseClaim::Held(current.turn_id.clone()));
        }
        let fencing = leases
            .get(&key)
            .map_or(1, |current| current.fencing.saturating_add(1));
        leases.insert(
            key,
            MemoryLease {
                turn_id: turn_id.clone(),
                owner: owner.to_owned(),
                fencing,
                heartbeat: Instant::now(),
            },
        );
        Ok(LeaseClaim::Granted(LeaseFencing::new(fencing)))
    }

    async fn heartbeat_lease(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
        fencing: LeaseFencing,
    ) -> Result<bool, StoreError> {
        let mut leases = self.lock_leases()?;
        if let Some(current) = leases.get_mut(&Self::key(scope, session_id))
            && current.turn_id == *turn_id
            && current.owner == owner
            && current.fencing == fencing.fencing
        {
            current.heartbeat = Instant::now();
            return Ok(true);
        }
        Ok(false)
    }

    async fn release_lease(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
        fencing: LeaseFencing,
    ) -> Result<(), StoreError> {
        let mut leases = self.lock_leases()?;
        let key = Self::key(scope, session_id);
        if leases.get(&key).is_some_and(|current| {
            current.turn_id == *turn_id
                && current.owner == owner
                && current.fencing == fencing.fencing
        }) {
            leases.remove(&key);
        }
        Ok(())
    }

    async fn append_fenced(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        session_id: &Ulid,
        event: &str,
        properties: serde_json::Value,
        ts: jiff::Timestamp,
        turn_id: &Ulid,
        owner: &str,
        fencing: LeaseFencing,
    ) -> Result<SessionEvent, StoreError> {
        let mut events = self.lock_events()?;
        let leases = self.lock_leases()?;
        let held = leases
            .get(&Self::key(scope, session_id))
            .is_some_and(|current| {
                current.turn_id == *turn_id
                    && current.owner == owner
                    && current.fencing == fencing.fencing
            });
        drop(leases);
        if !held {
            return Err(StoreError::LeaseLost);
        }
        let event = push_event(
            &mut events,
            scope,
            session_id,
            run_id,
            event,
            properties,
            ts,
        )?;
        drop(events);
        self.publish(scope, event.clone());
        Ok(event)
    }

    async fn persist_controller_event(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
        fencing: LeaseFencing,
        event: &serde_json::Value,
        terminal: bool,
    ) -> Result<u64, StoreError> {
        let key = Self::key(scope, session_id);
        let leases = self.lock_leases()?;
        let held = leases.get(&key).is_some_and(|current| {
            current.turn_id == *turn_id
                && current.owner == owner
                && current.fencing == fencing.fencing
        });
        if !held {
            return Err(StoreError::LeaseLost);
        }
        let key = (
            scope.org_id.clone(),
            scope.project_id.clone(),
            session_id.to_string(),
            turn_id.to_string(),
        );
        let mut controllers = self
            .controllers
            .lock()
            .map_err(|_| StoreError::Persistence("controller journal lock poisoned".to_owned()))?;
        let journal = controllers.entry(key).or_default();
        if journal.terminal {
            return Err(StoreError::InvalidEvent(
                "controller journal is already terminal".to_owned(),
            ));
        }
        if journal.pending.len() >= MAX_CONTROLLER_EVENTS {
            return Err(StoreError::Persistence(
                "controller event journal capacity exhausted".to_owned(),
            ));
        }
        journal.next_seq = journal
            .next_seq
            .checked_add(1)
            .ok_or(StoreError::SequenceExhausted)?;
        let seq = journal.next_seq;
        journal.pending.insert(seq, event.clone());
        journal.terminal = terminal;
        Ok(seq)
    }

    async fn controller_replay(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
    ) -> Result<ControllerReplay, StoreError> {
        let controllers = self
            .controllers
            .lock()
            .map_err(|_| StoreError::Persistence("controller journal lock poisoned".to_owned()))?;
        let key = (
            scope.org_id.clone(),
            scope.project_id.clone(),
            session_id.to_string(),
            turn_id.to_string(),
        );
        Ok(controllers.get(&key).map_or_else(
            || ControllerReplay {
                pending: Vec::new(),
                terminal: false,
            },
            |journal| ControllerReplay {
                pending: journal
                    .pending
                    .iter()
                    .map(|(seq, event)| PendingControllerEvent {
                        seq: *seq,
                        event: event.clone(),
                    })
                    .collect(),
                terminal: journal.terminal,
            },
        ))
    }

    async fn append_fenced_controller(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        session_id: &Ulid,
        event: &str,
        properties: serde_json::Value,
        ts: jiff::Timestamp,
        turn_id: &Ulid,
        owner: &str,
        fencing: LeaseFencing,
        controller_seq: Option<u64>,
    ) -> Result<SessionEvent, StoreError> {
        let Some(controller_seq) = controller_seq else {
            return self
                .append_fenced(
                    scope, run_id, session_id, event, properties, ts, turn_id, owner, fencing,
                )
                .await;
        };
        let mut events = self.lock_events()?;
        let mut leases = self.lock_leases()?;
        let mut controllers = self
            .controllers
            .lock()
            .map_err(|_| StoreError::Persistence("controller journal lock poisoned".to_owned()))?;
        let key = Self::key(scope, session_id);
        let journal_key = (
            scope.org_id.clone(),
            scope.project_id.clone(),
            session_id.to_string(),
            turn_id.to_string(),
        );
        let held = leases.get(&key).is_some_and(|current| {
            current.turn_id == *turn_id
                && current.owner == owner
                && current.fencing == fencing.fencing
        });
        if !held {
            return Err(StoreError::LeaseLost);
        }
        let journal = controllers
            .get_mut(&journal_key)
            .ok_or(StoreError::LeaseLost)?;
        if journal.pending.keys().next() != Some(&controller_seq) {
            return Err(StoreError::InvalidEvent(
                "controller events must be committed in journal order".to_owned(),
            ));
        }
        let event = push_event(
            &mut events,
            scope,
            session_id,
            run_id,
            event,
            properties,
            ts,
        )?;
        journal.pending.remove(&controller_seq);
        drop(controllers);
        drop(leases);
        drop(events);
        self.publish(scope, event.clone());
        Ok(event)
    }

    async fn ack_fenced_controller(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
        fencing: LeaseFencing,
        controller_seq: u64,
    ) -> Result<(), StoreError> {
        let key = Self::key(scope, session_id);
        let leases = self.lock_leases()?;
        let held = leases.get(&key).is_some_and(|current| {
            current.turn_id == *turn_id
                && current.owner == owner
                && current.fencing == fencing.fencing
        });
        if !held {
            return Err(StoreError::LeaseLost);
        }
        let key = (
            scope.org_id.clone(),
            scope.project_id.clone(),
            session_id.to_string(),
            turn_id.to_string(),
        );
        let mut controllers = self
            .controllers
            .lock()
            .map_err(|_| StoreError::Persistence("controller journal lock poisoned".to_owned()))?;
        let journal = controllers.get_mut(&key).ok_or(StoreError::LeaseLost)?;
        if journal.pending.keys().next() != Some(&controller_seq) {
            return Err(StoreError::InvalidEvent(
                "controller events must be committed in journal order".to_owned(),
            ));
        }
        journal.pending.remove(&controller_seq);
        Ok(())
    }

    async fn prune_controller_events(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
    ) -> Result<(), StoreError> {
        let mut controllers = self
            .controllers
            .lock()
            .map_err(|_| StoreError::Persistence("controller journal lock poisoned".to_owned()))?;
        let key = (
            scope.org_id.clone(),
            scope.project_id.clone(),
            session_id.to_string(),
            turn_id.to_string(),
        );
        if let Some(journal) = controllers.get(&key)
            && journal.terminal
            && journal.pending.is_empty()
        {
            controllers.remove(&key);
        }
        Ok(())
    }

    async fn recover_unfinished(&self) -> Result<usize, StoreError> {
        let mut events = self.lock_events()?;
        let mut leases = self.lock_leases()?;
        let mut controllers = self
            .controllers
            .lock()
            .map_err(|_| StoreError::Persistence("controller journal lock poisoned".to_owned()))?;
        let mut recovered = Vec::new();
        let mut stale = Vec::new();
        let mut recovered_turns = Vec::new();
        for (key, session) in events.iter_mut() {
            let lease = leases.get(key).cloned();
            let live = lease
                .as_ref()
                .is_some_and(|lease| lease.heartbeat.elapsed() < LEASE_STALE);
            if live {
                continue;
            }
            if let Some(lease) = lease {
                stale.push((key.clone(), lease));
            }
            let turns = session
                .iter()
                .filter(|event| is_unfinished(session, event))
                .filter_map(SessionEvent::turn_id)
                .collect::<Vec<_>>();
            for turn_id in turns {
                let start = session
                    .iter()
                    .find(|event| {
                        event.event == "run.session.turn.started"
                            && event.turn_id().as_ref() == Some(&turn_id)
                    })
                    .cloned();
                let Some(start) = start else {
                    continue;
                };
                let seq = session
                    .last()
                    .map_or(0, |event| event.seq)
                    .checked_add(1)
                    .ok_or(StoreError::SequenceExhausted)?;
                let event = SessionEvent {
                    seq,
                    session_id: start.session_id.clone(),
                    run_id: start.run_id.clone(),
                    ts: jiff::Timestamp::now(),
                    event: "run.session.turn.interrupted".to_owned(),
                    properties: json!({
                        "turn_id": turn_id,
                        "error": "Interrupted.",
                        "recovered": true
                    }),
                };
                session.push(event.clone());
                recovered.push(LiveEvent {
                    scope: Scope::new(key.0.clone(), key.1.clone()),
                    event,
                });
                recovered_turns.push((key.clone(), turn_id));
            }
        }
        controllers.retain(|(org, project, session, turn), _| {
            !recovered_turns
                .iter()
                .any(|((key_org, key_project, key_session), turn_id)| {
                    key_org == org
                        && key_project == project
                        && key_session == session
                        && turn_id.as_str() == turn.as_str()
                })
        });
        drop(controllers);
        for (key, lease) in stale {
            let current = leases.get(&key);
            if current.is_some_and(|current| {
                current.turn_id == lease.turn_id
                    && current.owner == lease.owner
                    && current.fencing == lease.fencing
                    && current.heartbeat == lease.heartbeat
            }) {
                leases.remove(&key);
            }
        }
        drop(leases);
        drop(events);
        for live in &recovered {
            let _ = self.live.send(live.clone());
        }
        Ok(recovered.len())
    }

    fn subscribe(&self) -> broadcast::Receiver<LiveEvent> {
        self.live.subscribe()
    }
}
fn push_event(
    events: &mut HashMap<(Arc<str>, Arc<str>, String), Vec<SessionEvent>>,
    scope: &Scope,
    session_id: &Ulid,
    run_id: &Ulid,
    event: &str,
    properties: serde_json::Value,
    ts: jiff::Timestamp,
) -> Result<SessionEvent, StoreError> {
    let session = events
        .entry(MemorySessionStore::key(scope, session_id))
        .or_default();
    let seq = session
        .last()
        .map_or(0, |event| event.seq)
        .checked_add(1)
        .ok_or(StoreError::SequenceExhausted)?;
    let event = SessionEvent {
        seq,
        session_id: session_id.clone(),
        run_id: run_id.clone(),
        ts,
        event: event.to_owned(),
        properties,
    };
    session.push(event.clone());
    Ok(event)
}

fn is_unfinished(session: &[SessionEvent], start: &SessionEvent) -> bool {
    start.event == "run.session.turn.started"
        && !session.iter().any(|other| {
            other.turn_id() == start.turn_id() && TERMINAL_EVENTS.contains(&other.event.as_str())
        })
}
