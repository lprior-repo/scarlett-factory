use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use super::{LiveEvent, Scope, SessionStore, Ulid};

type TurnKey = (Arc<str>, Arc<str>, String);
type ActiveSlot = Arc<Mutex<Option<ActiveTurn>>>;

#[derive(Default)]
pub struct TurnRuntimes {
    entries: Mutex<HashMap<TurnKey, ActiveSlot>>,
}

struct ActiveTurn {
    turn_id: Ulid,
    cancel: CancellationToken,
}

pub struct TurnLease {
    active: ActiveSlot,
    turn_id: Ulid,
}

impl TurnLease {
    pub fn cancellation(&self) -> CancellationToken {
        self.active
            .lock()
            .ok()
            .and_then(|active| active.as_ref().map(|active| active.cancel.clone()))
            .unwrap_or_default()
    }

    pub fn interrupted(&self) -> bool {
        self.cancellation().is_cancelled()
    }
}

impl Drop for TurnLease {
    fn drop(&mut self) {
        if let Ok(mut active) = self.active.lock()
            && active
                .as_ref()
                .is_some_and(|current| current.turn_id == self.turn_id)
        {
            *active = None;
        }
    }
}

pub struct PendingInterrupt {
    active: ActiveSlot,
    turn_id: Ulid,
}

impl PendingInterrupt {
    pub fn cancel(self) {
        let cancel = self.active.lock().ok().and_then(|mut active| {
            let current = active
                .as_mut()
                .filter(|current| current.turn_id == self.turn_id)?;
            Some(current.cancel.clone())
        });
        if let Some(cancel) = cancel {
            cancel.cancel();
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReserveTurnError {
    Active(Ulid),
    Unavailable,
}

impl TurnRuntimes {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn key(scope: &Scope, session_id: &Ulid) -> TurnKey {
        (
            scope.org_id.clone(),
            scope.project_id.clone(),
            session_id.to_string(),
        )
    }

    fn slot(&self, scope: &Scope, session_id: &Ulid) -> Result<ActiveSlot, ReserveTurnError> {
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| ReserveTurnError::Unavailable)?;
        Ok(entries
            .entry(Self::key(scope, session_id))
            .or_insert_with(|| Arc::new(Mutex::new(None)))
            .clone())
    }

    pub fn reserve(
        self: &Arc<Self>,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: Ulid,
    ) -> Result<TurnLease, ReserveTurnError> {
        let active = self.slot(scope, session_id)?;
        let mut slot = active.lock().map_err(|_| ReserveTurnError::Unavailable)?;
        if let Some(current) = slot.as_ref() {
            return Err(ReserveTurnError::Active(current.turn_id.clone()));
        }
        *slot = Some(ActiveTurn {
            turn_id: turn_id.clone(),
            cancel: CancellationToken::new(),
        });
        drop(slot);
        Ok(TurnLease { active, turn_id })
    }

    pub fn request_interrupt(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
    ) -> Option<PendingInterrupt> {
        let active = self
            .entries
            .lock()
            .ok()?
            .get(&Self::key(scope, session_id))?
            .clone();
        let matches = active
            .lock()
            .ok()?
            .as_ref()
            .is_some_and(|current| current.turn_id == *turn_id);
        matches.then(|| PendingInterrupt {
            active,
            turn_id: turn_id.clone(),
        })
    }
}

pub async fn forward_events(
    scope: Scope,
    session_id: Ulid,
    store: Arc<dyn SessionStore>,
    receiver: broadcast::Receiver<LiveEvent>,
    sender: mpsc::Sender<Result<axum::response::sse::Event, std::convert::Infallible>>,
    next_seq: u32,
) {
    forward(scope, session_id, None, store, receiver, sender, next_seq).await;
}

pub async fn forward_turn_events(
    scope: Scope,
    session_id: Ulid,
    turn_id: Ulid,
    store: Arc<dyn SessionStore>,
    receiver: broadcast::Receiver<LiveEvent>,
    sender: mpsc::Sender<Result<axum::response::sse::Event, std::convert::Infallible>>,
    next_seq: u32,
) {
    forward(
        scope,
        session_id,
        Some(turn_id),
        store,
        receiver,
        sender,
        next_seq,
    )
    .await;
}

async fn forward(
    scope: Scope,
    session_id: Ulid,
    turn_id: Option<Ulid>,
    store: Arc<dyn SessionStore>,
    mut receiver: broadcast::Receiver<LiveEvent>,
    sender: mpsc::Sender<Result<axum::response::sse::Event, std::convert::Infallible>>,
    next_seq: u32,
) {
    let mut next_seq = next_seq;
    loop {
        if !replay(
            &scope,
            &session_id,
            turn_id.as_ref(),
            &store,
            &sender,
            &mut next_seq,
        )
        .await
        {
            return;
        }
        let received = tokio::select! {
            biased;
            () = sender.closed() => return,
            received = receiver.recv() => received,
        };
        match received {
            Ok(live) if live.scope == scope && live.event.session_id == session_id => {
                if live.event.seq > next_seq {
                    continue;
                }
                if live.event.seq == next_seq {
                    next_seq = live.event.seq.saturating_add(1);
                    if send_if_match(&sender, &live.event, turn_id.as_ref()).await {
                        return;
                    }
                }
            }
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

pub async fn replay(
    scope: &Scope,
    session_id: &Ulid,
    turn_id: Option<&Ulid>,
    store: &Arc<dyn SessionStore>,
    sender: &mpsc::Sender<Result<axum::response::sse::Event, std::convert::Infallible>>,
    next_seq: &mut u32,
) -> bool {
    loop {
        let batch = match store.list_from(scope, session_id, *next_seq, 257).await {
            Ok(batch) => batch,
            Err(_) => return false,
        };
        let more = batch.len() > 256;
        for event in batch.into_iter().take(256) {
            *next_seq = event.seq.saturating_add(1);
            if send_if_match(sender, &event, turn_id).await {
                return false;
            }
        }
        if !more {
            return true;
        }
    }
}

async fn send_if_match(
    sender: &mpsc::Sender<Result<axum::response::sse::Event, std::convert::Infallible>>,
    event: &super::SessionEvent,
    turn_id: Option<&Ulid>,
) -> bool {
    let matching_turn = turn_id.is_none_or(|id| event.turn_id().as_ref() == Some(id));
    if matching_turn
        && sender
            .send(Ok(super::http::sse_event(event)))
            .await
            .is_err()
    {
        return true;
    }
    matching_turn && turn_id.is_some() && event.ends_turn()
}

pub fn event_sink(
    scope: Scope,
    run_id: Ulid,
    session_id: Ulid,
    store: Arc<dyn SessionStore>,
) -> super::TurnEventSink {
    Arc::new(move |event: &'static str, properties: serde_json::Value| {
        let scope = scope.clone();
        let run_id = run_id.clone();
        let session_id = session_id.clone();
        let store = store.clone();
        Box::pin(async move {
            store
                .append(
                    &scope,
                    &run_id,
                    &session_id,
                    event,
                    properties,
                    jiff::Timestamp::now(),
                )
                .await
                .map_err(|error| error.to_string())
        })
    })
}
