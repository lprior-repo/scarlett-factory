use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::{LiveEvent, Scope, SessionEvent, SessionStore, Ulid};

type TurnKey = (Arc<str>, Arc<str>, String);
type ActiveSlot = Arc<AsyncMutex<Option<ActiveTurn>>>;
type EventAck = oneshot::Sender<Result<SessionEvent, String>>;

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

pub enum TurnCommand {
    Event {
        name: &'static str,
        properties: Value,
        ack: EventAck,
    },
    Terminal {
        name: &'static str,
        properties: Value,
        ack: EventAck,
    },
    Interrupt {
        ack: EventAck,
    },
}

pub type TurnCommandSender = mpsc::UnboundedSender<TurnCommand>;

struct ActiveTurn {
    turn_id: Ulid,
    cancel: CancellationToken,
    interrupt: Option<TurnCommandSender>,
}

pub struct TurnRuntimes {
    entries: Mutex<HashMap<TurnKey, ActiveSlot>>,
    owner: String,
}

pub struct TurnLease {
    active: ActiveSlot,
    turn_id: Ulid,
    cancel: CancellationToken,
}

impl Drop for TurnLease {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.active.try_lock() {
            if slot
                .as_ref()
                .is_some_and(|current| current.turn_id == self.turn_id)
            {
                *slot = None;
            }
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let active = self.active.clone();
            let turn_id = self.turn_id.clone();
            handle.spawn(async move {
                release_turn(&active, &turn_id).await;
            });
        }
    }
}

impl TurnLease {
    pub fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub async fn release(self) {
        release_turn(&self.active, &self.turn_id).await;
    }
}

async fn release_turn(active: &ActiveSlot, turn_id: &Ulid) {
    let mut slot = active.lock().await;
    if slot
        .as_ref()
        .is_some_and(|current| current.turn_id == *turn_id)
    {
        *slot = None;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReserveTurnError {
    Active(Ulid),
    Unavailable,
}

pub struct PendingInterrupt {
    cancel: CancellationToken,
    sender: TurnCommandSender,
}

impl PendingInterrupt {
    pub fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub async fn interrupt(&self) -> Result<SessionEvent, String> {
        let (ack, result) = oneshot::channel();
        self.sender
            .send(TurnCommand::Interrupt { ack })
            .map_err(|_| "Turn event writer is no longer running.".to_owned())?;
        result
            .await
            .map_err(|_| "Turn event writer dropped the interrupt.".to_owned())?
    }
}

impl TurnRuntimes {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(HashMap::new()),
            owner: Ulid::new().to_string(),
        })
    }

    pub fn owner(&self) -> &str {
        &self.owner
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
            .or_insert_with(|| Arc::new(AsyncMutex::new(None)))
            .clone())
    }

    pub async fn reserve(
        self: &Arc<Self>,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: Ulid,
        writer: TurnCommandSender,
    ) -> Result<TurnLease, ReserveTurnError> {
        let active = self.slot(scope, session_id)?;
        let mut slot = active.lock().await;
        if let Some(current) = slot.as_ref() {
            return Err(ReserveTurnError::Active(current.turn_id.clone()));
        }
        let cancel = CancellationToken::new();
        *slot = Some(ActiveTurn {
            turn_id: turn_id.clone(),
            cancel: cancel.clone(),
            interrupt: Some(writer),
        });
        drop(slot);
        Ok(TurnLease {
            active,
            turn_id,
            cancel,
        })
    }

    pub async fn request_interrupt(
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
        let mut slot = active.lock().await;
        let current = slot.as_mut()?;
        if current.turn_id != *turn_id {
            return None;
        }
        let sender = current.interrupt.take()?;
        let pending = PendingInterrupt {
            cancel: current.cancel.clone(),
            sender,
        };
        pending.cancel.cancel();
        Some(pending)
    }

    pub async fn finish(&self, scope: &Scope, session_id: &Ulid, turn_id: &Ulid) {
        let active = self
            .entries
            .lock()
            .ok()
            .and_then(|entries| entries.get(&Self::key(scope, session_id)).cloned());
        if let Some(active) = active {
            release_turn(&active, turn_id).await;
        }
    }
}

pub struct TurnWriter {
    commands: TurnCommandSender,
    cancel: CancellationToken,
}

impl TurnWriter {
    pub async fn start(
        scope: Scope,
        run_id: Ulid,
        session_id: Ulid,
        turn_id: Ulid,
        store: Arc<dyn SessionStore>,
        runtimes: Arc<TurnRuntimes>,
    ) -> Result<Self, ReserveTurnError> {
        let (commands, receiver) = mpsc::unbounded_channel();
        let lease = runtimes
            .reserve(&scope, &session_id, turn_id.clone(), commands.clone())
            .await?;
        let cancel = lease.cancellation();
        let owner = runtimes.owner().to_owned();
        let task = tokio::spawn(async move {
            run_writer(
                scope, run_id, session_id, turn_id, store, runtimes, lease, owner, receiver,
            )
            .await;
        });
        drop(task);
        Ok(Self { commands, cancel })
    }

    pub fn sender(&self) -> TurnCommandSender {
        self.commands.clone()
    }

    pub fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub async fn send(
        &self,
        name: &'static str,
        properties: Value,
    ) -> Result<SessionEvent, String> {
        send_event(&self.commands, name, properties, false).await
    }

    pub async fn terminate(
        &self,
        name: &'static str,
        properties: Value,
    ) -> Result<SessionEvent, String> {
        send_event(&self.commands, name, properties, true).await
    }
}

async fn send_event(
    commands: &TurnCommandSender,
    name: &'static str,
    properties: Value,
    terminal: bool,
) -> Result<SessionEvent, String> {
    let (ack, result) = oneshot::channel();
    let command = if terminal {
        TurnCommand::Terminal {
            name,
            properties,
            ack,
        }
    } else {
        TurnCommand::Event {
            name,
            properties,
            ack,
        }
    };
    commands
        .send(command)
        .map_err(|_| "Turn event writer is no longer running.".to_owned())?;
    result
        .await
        .map_err(|_| "Turn event writer dropped the event.".to_owned())?
}

pub fn writer_sink(commands: TurnCommandSender) -> super::TurnEventSink {
    Arc::new(move |name: &'static str, properties: Value| {
        let commands = commands.clone();
        Box::pin(async move { send_event(&commands, name, properties, false).await })
    })
}

struct WriterState {
    scope: Scope,
    run_id: Ulid,
    session_id: Ulid,
    turn_id: Ulid,
    store: Arc<dyn SessionStore>,
    runtimes: Arc<TurnRuntimes>,
    owner: String,
    finished: bool,
}

impl WriterState {
    async fn append(&self, name: &str, properties: Value) -> Result<SessionEvent, String> {
        self.store
            .append(
                &self.scope,
                &self.run_id,
                &self.session_id,
                name,
                properties,
                jiff::Timestamp::now(),
            )
            .await
            .map_err(|error| error.to_string())
    }

    fn fail_properties(&self, error: &str) -> Value {
        json!({
            "turn_id": self.turn_id,
            "error": error,
            "code": "agent_error",
            "retryable": false
        })
    }

    async fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if let Err(error) = self
            .store
            .release_lease(&self.scope, &self.session_id, &self.turn_id, &self.owner)
            .await
        {
            tracing::error!(%error, "failed to release session turn lease");
        }
        self.runtimes
            .finish(&self.scope, &self.session_id, &self.turn_id)
            .await;
    }

    async fn heartbeat(&self) {
        if let Err(error) = self
            .store
            .heartbeat_lease(&self.scope, &self.session_id, &self.turn_id, &self.owner)
            .await
        {
            tracing::error!(%error, "failed to heartbeat session turn lease");
        }
    }
}

async fn run_writer(
    scope: Scope,
    run_id: Ulid,
    session_id: Ulid,
    turn_id: Ulid,
    store: Arc<dyn SessionStore>,
    runtimes: Arc<TurnRuntimes>,
    lease: TurnLease,
    owner: String,
    mut receiver: mpsc::UnboundedReceiver<TurnCommand>,
) {
    let mut state = WriterState {
        scope,
        run_id,
        session_id,
        turn_id,
        store,
        runtimes,
        owner,
        finished: false,
    };
    let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
    heartbeat.tick().await;
    loop {
        let command = tokio::select! {
            _ = heartbeat.tick(), if !state.finished => {
                state.heartbeat().await;
                continue;
            }
            command = receiver.recv() => command,
        };
        let Some(command) = command else {
            if !state.finished {
                let error = "Turn event writer closed before a terminal event.".to_owned();
                let properties = state.fail_properties(&error);
                if let Err(append) = state.append("run.session.turn.failed", properties).await {
                    tracing::error!(error = %append, "failed to persist turn writer failure");
                }
            }
            break;
        };
        match command {
            TurnCommand::Event {
                name,
                properties,
                ack,
            } => {
                let result = if state.finished {
                    Err("Turn already has a terminal event.".to_owned())
                } else {
                    state.append(name, properties).await
                };
                let _ = ack.send(result);
            }
            TurnCommand::Terminal {
                name,
                properties,
                ack,
            } => {
                if state.finished {
                    let _ = ack.send(Err("Turn already has a terminal event.".to_owned()));
                    continue;
                }
                let result = state.append(name, properties).await;
                if let Err(error) = &result {
                    tracing::error!(%error, "failed to persist terminal turn event");
                    let properties = state.fail_properties(error);
                    if let Err(append) = state.append("run.session.turn.failed", properties).await {
                        tracing::error!(error = %append, "failed to persist terminal fallback");
                    }
                }
                let _ = ack.send(result);
                state.finish().await;
            }
            TurnCommand::Interrupt { ack } => {
                if state.finished {
                    let _ = ack.send(Err("Turn already has a terminal event.".to_owned()));
                    continue;
                }
                let result = state
                    .append(
                        "run.session.turn.interrupted",
                        json!({"turn_id": state.turn_id, "error": "Interrupted."}),
                    )
                    .await;
                let _ = ack.send(result);
                state.finish().await;
            }
        }
    }
    drop(lease);
    state.finish().await;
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
    'replay: loop {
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
                if live.event.seq < next_seq {
                    continue;
                }
                if live.event.seq > next_seq {
                    continue 'replay;
                }
                next_seq = live.event.seq.saturating_add(1);
                if send_if_match(&sender, &live.event, turn_id.as_ref()).await {
                    return;
                }
            }
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(_)) => continue 'replay,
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
