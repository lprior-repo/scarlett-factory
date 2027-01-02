use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::{
    LeaseClaim, LeaseFencing, LiveEvent, Scope, SessionEvent, SessionStore, StoreError, Ulid,
};

type TurnKey = (Arc<str>, Arc<str>, String);
type ActiveSlot = Arc<AsyncMutex<Option<ActiveTurn>>>;
type EventAck = oneshot::Sender<Result<SessionEvent, String>>;

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

pub enum TurnCommand {
    Event {
        name: &'static str,
        properties: Value,
        controller_seq: Option<u64>,
        ack: EventAck,
    },
    ControllerCapture {
        event: Value,
        terminal: bool,
        ack: oneshot::Sender<Result<u64, String>>,
    },
    ControllerAck {
        controller_seq: u64,
        ack: oneshot::Sender<Result<(), String>>,
    },
    Terminal {
        name: &'static str,
        properties: Value,
        ack: EventAck,
    },
    InterruptRequested {
        properties: Value,
        ack: EventAck,
    },
    LeaseLost,
}

pub type TurnCommandSender = mpsc::Sender<TurnCommand>;

struct ActiveTurn {
    turn_id: Ulid,
    interrupt: Option<mpsc::WeakSender<TurnCommand>>,
}

struct RegisteredCancellation {
    turn_id: Ulid,
    cancel: CancellationToken,
}

type CancellationMap = Mutex<HashMap<TurnKey, RegisteredCancellation>>;

pub struct TurnRuntimes {
    entries: Mutex<HashMap<TurnKey, ActiveSlot>>,
    cancellations: CancellationMap,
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
        if tokio::runtime::Handle::try_current().is_ok() {
            let active = self.active.clone();
            let turn_id = self.turn_id.clone();
            crate::queue_workers::QUEUE.track("session slot release", async move {
                release_turn_owned(active, turn_id).await;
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

async fn release_turn_owned(active: ActiveSlot, turn_id: Ulid) {
    release_turn(&active, &turn_id).await;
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

pub(super) enum InterruptError {
    Inactive,
    Persistence(String),
}

pub struct PendingInterrupt {
    sender: TurnCommandSender,
}

impl PendingInterrupt {
    pub(super) async fn request(&self, turn_id: &Ulid) -> Result<SessionEvent, InterruptError> {
        let (ack, result) = oneshot::channel();
        let properties = json!({ "turn_id": turn_id, "error": "Interrupt requested." });
        self.sender
            .send(TurnCommand::InterruptRequested { properties, ack })
            .await
            .map_err(|_| InterruptError::Inactive)?;
        result.await.map_err(|_| InterruptError::Inactive)?
            .map_err(InterruptError::Persistence)
    }
}

impl TurnRuntimes {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(HashMap::new()),
            cancellations: Mutex::new(HashMap::new()),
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
            interrupt: Some(writer.downgrade()),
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
        let sender = current.interrupt.take()?.upgrade()?;
        Some(PendingInterrupt { sender })
    }

    fn cancellations(&self) -> MutexGuard<'_, HashMap<TurnKey, RegisteredCancellation>> {
        self.cancellations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn register_cancel(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        cancel: CancellationToken,
    ) {
        self.cancellations().insert(
            Self::key(scope, session_id),
            RegisteredCancellation {
                turn_id: turn_id.clone(),
                cancel,
            },
        );
    }

    pub fn cancel_turn(&self, scope: &Scope, session_id: &Ulid, turn_id: &Ulid) {
        if let Some(registered) = self.cancellations().get(&Self::key(scope, session_id))
            && registered.turn_id == *turn_id
        {
            registered.cancel.cancel();
        }
    }

    pub async fn finish(&self, scope: &Scope, session_id: &Ulid, turn_id: &Ulid) {
        {
            let mut cancellations = self.cancellations();
            if cancellations
                .get(&Self::key(scope, session_id))
                .is_some_and(|registered| registered.turn_id == *turn_id)
            {
                cancellations.remove(&Self::key(scope, session_id));
            }
        }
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

#[derive(Debug)]
pub enum StartTurnWriterError {
    Reserve(ReserveTurnError),
    Store(StoreError),
}

impl From<ReserveTurnError> for StartTurnWriterError {
    fn from(error: ReserveTurnError) -> Self {
        Self::Reserve(error)
    }
}

impl From<StoreError> for StartTurnWriterError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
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
    ) -> Result<Self, StartTurnWriterError> {
        let (commands, receiver) = mpsc::channel(64);
        let lease = runtimes
            .reserve(&scope, &session_id, turn_id.clone(), commands.clone())
            .await?;
        let owner = runtimes.owner().to_owned();
        let fencing = match store
            .claim_lease(&scope, &session_id, &turn_id, &owner)
            .await
        {
            Ok(LeaseClaim::Granted(fencing)) => fencing,
            Ok(LeaseClaim::Held(active)) => {
                drop(lease);
                return Err(ReserveTurnError::Active(active).into());
            }
            Err(error) => {
                drop(lease);
                return Err(StartTurnWriterError::Store(error));
            }
        };
        let cancel = lease.cancellation();
        let task = crate::queue_workers::QUEUE.track("session writer", async move {
            run_writer(
                scope, run_id, session_id, turn_id, store, runtimes, lease, owner, fencing,
                receiver,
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
        send_event(&self.commands, name, properties, None, false).await
    }

    pub async fn terminate(
        &self,
        name: &'static str,
        properties: Value,
    ) -> Result<SessionEvent, String> {
        send_event(&self.commands, name, properties, None, true).await
    }
}

async fn send_event(
    commands: &TurnCommandSender,
    name: &'static str,
    properties: Value,
    controller_seq: Option<u64>,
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
            controller_seq,
            ack,
        }
    };
    commands
        .send(command)
        .await
        .map_err(|_| "Turn event writer is no longer running.".to_owned())?;
    result
        .await
        .map_err(|_| "Turn event writer dropped the event.".to_owned())?
}

pub fn writer_sink(commands: TurnCommandSender) -> super::TurnEventSink {
    Arc::new(
        move |name: &'static str, properties: Value, controller_seq: Option<u64>| {
            let commands = commands.clone();
            Box::pin(
                async move { send_event(&commands, name, properties, controller_seq, false).await },
            )
        },
    )
}

pub fn capture_sink(
    commands: TurnCommandSender,
    terminal: bool,
    event: Value,
) -> Pin<Box<dyn Future<Output = Result<u64, String>> + Send>> {
    Box::pin(async move {
        let (ack, result) = oneshot::channel();
        commands
            .send(TurnCommand::ControllerCapture {
                event,
                terminal,
                ack,
            })
            .await
            .map_err(|_| "Turn event writer is no longer running.".to_owned())?;
        result
            .await
            .map_err(|_| "Turn event writer dropped the event.".to_owned())?
    })
}

pub fn acknowledge_capture(
    commands: TurnCommandSender,
    controller_seq: u64,
) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
    Box::pin(async move {
        let (ack, result) = oneshot::channel();
        commands
            .send(TurnCommand::ControllerAck {
                controller_seq,
                ack,
            })
            .await
            .map_err(|_| "Turn event writer is no longer running.".to_owned())?;
        result
            .await
            .map_err(|_| "Turn event writer dropped the event.".to_owned())?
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
    fencing: LeaseFencing,
    finished: bool,
    lost: bool,
}

impl WriterState {
    async fn append(
        &self,
        name: &str,
        properties: Value,
        controller_seq: Option<u64>,
    ) -> Result<SessionEvent, StoreError> {
        self.store
            .append_fenced_controller(
                &self.scope,
                &self.run_id,
                &self.session_id,
                name,
                properties,
                jiff::Timestamp::now(),
                &self.turn_id,
                &self.owner,
                self.fencing,
                controller_seq,
            )
            .await
    }

    async fn capture(&self, event: Value, terminal: bool) -> Result<u64, StoreError> {
        self.store
            .persist_controller_event(
                &self.scope,
                &self.session_id,
                &self.turn_id,
                &self.owner,
                self.fencing,
                &event,
                terminal,
            )
            .await
    }

    async fn acknowledge(&self, controller_seq: u64) -> Result<(), StoreError> {
        self.store
            .ack_fenced_controller(
                &self.scope,
                &self.session_id,
                &self.turn_id,
                &self.owner,
                self.fencing,
                controller_seq,
            )
            .await
    }

    fn fail_properties(&self, error: &str) -> Value {
        json!({
            "turn_id": self.turn_id,
            "error": error,
            "code": "agent_error",
            "retryable": false
        })
    }

    async fn fail_and_finish(&mut self, error: &StoreError) {
        let properties = self.fail_properties(&error.to_string());
        match self.append("run.session.turn.failed", properties, None).await {
            Ok(_) => {}
            Err(StoreError::LeaseLost) => return self.lose_lease().await,
            Err(fallback) => tracing::error!(%fallback, "failed to persist terminal fallback"),
        }
        self.finish().await;
    }

    async fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if !self.lost
            && let Err(error) = self
                .store
                .release_lease(
                    &self.scope,
                    &self.session_id,
                    &self.turn_id,
                    &self.owner,
                    self.fencing,
                )
                .await
        {
            tracing::error!(%error, "failed to release session turn lease");
        }
        self.runtimes
            .finish(&self.scope, &self.session_id, &self.turn_id)
            .await;
    }

    async fn heartbeat(&mut self) {
        match self
            .store
            .heartbeat_lease(
                &self.scope,
                &self.session_id,
                &self.turn_id,
                &self.owner,
                self.fencing,
            )
            .await
        {
            Ok(true) => {}
            Ok(false) => self.lose_lease().await,
            Err(error) => {
                tracing::error!(%error, "failed to heartbeat session turn lease");
            }
        }
    }

    async fn lose_lease(&mut self) {
        if self.finished && self.lost {
            return;
        }
        self.finished = true;
        self.lost = true;
        tracing::error!(turn_id = %self.turn_id, "session turn lease lost");
        self.runtimes
            .cancel_turn(&self.scope, &self.session_id, &self.turn_id);
        self.runtimes
            .finish(&self.scope, &self.session_id, &self.turn_id)
            .await;
    }
}

const TERMINAL_REJECTED: &str = "Turn already has a terminal event.";
const LEASE_LOST: &str = "Session turn lease lost.";

async fn run_writer(
    scope: Scope,
    run_id: Ulid,
    session_id: Ulid,
    turn_id: Ulid,
    store: Arc<dyn SessionStore>,
    runtimes: Arc<TurnRuntimes>,
    lease: TurnLease,
    owner: String,
    fencing: LeaseFencing,
    mut receiver: mpsc::Receiver<TurnCommand>,
) {
    let mut state = WriterState {
        scope,
        run_id,
        session_id,
        turn_id,
        store,
        runtimes,
        owner,
        fencing,
        finished: false,
        lost: false,
    };
    state.runtimes.register_cancel(
        &state.scope,
        &state.session_id,
        &state.turn_id,
        lease.cancellation(),
    );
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
            if !state.finished && !state.lost {
                let properties =
                    state.fail_properties("Turn event writer closed before a terminal event.");
                match state
                    .append("run.session.turn.failed", properties, None)
                    .await
                {
                    Ok(_) => {}
                    Err(error) => tracing::error!(%error, "failed to persist turn writer failure"),
                }
            }
            break;
        };
        match command {
            TurnCommand::LeaseLost => {
                state.lose_lease().await;
                break;
            }
            TurnCommand::Event {
                name,
                properties,
                controller_seq,
                ack,
            } => {
                if state.finished {
                    let _ = ack.send(Err(TERMINAL_REJECTED.to_owned()));
                    continue;
                }
                match state.append(name, properties, controller_seq).await {
                    Ok(event) => {
                        let _ = ack.send(Ok(event));
                    }
                    Err(StoreError::LeaseLost) => {
                        let _ = ack.send(Err(LEASE_LOST.to_owned()));
                        state.lose_lease().await;
                        break;
                    }
                    Err(error) => {
                        let _ = ack.send(Err(error.to_string()));
                    }
                }
            }
            TurnCommand::InterruptRequested { properties, ack } => {
                if state.finished {
                    let _ = ack.send(Err(TERMINAL_REJECTED.to_owned()));
                    continue;
                }
                match state
                    .append("run.session.turn.interrupt_requested", properties, None)
                    .await
                {
                    Ok(event) => {
                        lease.cancellation().cancel();
                        let _ = ack.send(Ok(event));
                    }
                    Err(StoreError::LeaseLost) => {
                        state.lose_lease().await;
                        let _ = ack.send(Err(LEASE_LOST.to_owned()));
                        break;
                    }
                    Err(error) => {
                        lease.cancellation().cancel();
                        state.fail_and_finish(&error).await;
                        let _ = ack.send(Err(error.to_string()));
                        break;
                    }
                }
            }
            TurnCommand::ControllerCapture {
                event,
                terminal,
                ack,
            } => match state.capture(event, terminal).await {
                Ok(seq) => {
                    let _ = ack.send(Ok(seq));
                }
                Err(StoreError::LeaseLost) => {
                    let _ = ack.send(Err(LEASE_LOST.to_owned()));
                    state.lose_lease().await;
                    break;
                }
                Err(error) => {
                    let _ = ack.send(Err(error.to_string()));
                }
            },
            TurnCommand::ControllerAck {
                controller_seq,
                ack,
            } => match state.acknowledge(controller_seq).await {
                Ok(()) => {
                    let _ = ack.send(Ok(()));
                }
                Err(StoreError::LeaseLost) => {
                    let _ = ack.send(Err(LEASE_LOST.to_owned()));
                    state.lose_lease().await;
                    break;
                }
                Err(error) => {
                    let _ = ack.send(Err(error.to_string()));
                }
            },
            TurnCommand::Terminal {
                name,
                properties,
                ack,
            } => {
                if state.finished {
                    let _ = ack.send(Err(TERMINAL_REJECTED.to_owned()));
                    continue;
                }
                match state.append(name, properties, None).await {
                    Ok(event) => {
                        if let Err(error) = state
                            .store
                            .prune_controller_events(
                                &state.scope,
                                &state.session_id,
                                &state.turn_id,
                            )
                            .await
                        {
                            tracing::error!(%error, "failed to prune controller journal");
                        }
                        let _ = ack.send(Ok(event));
                        state.finish().await;
                        break;
                    }
                    Err(StoreError::LeaseLost) => {
                        let _ = ack.send(Err(LEASE_LOST.to_owned()));
                        state.lose_lease().await;
                        break;
                    }
                    Err(error) => {
                        tracing::error!(%error, "failed to persist terminal turn event");
                        state.fail_and_finish(&error).await;
                        let _ = ack.send(Err(error.to_string()));
                        break;
                    }
                }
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
            () = tokio::time::sleep(Duration::from_millis(250)) => continue 'replay,
        };
        match received {
            Ok(live) if live.scope.org_id == scope.org_id
                && live.scope.project_id == scope.project_id
                && live.event.session_id == session_id =>
            {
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

#[cfg(test)]
#[tokio::test]
async fn bounded_capture_waits_for_capacity_and_reports_writer_shutdown() {
    let (tx, mut rx) = mpsc::channel(1);
    assert!(tx.try_send(TurnCommand::LeaseLost).is_ok());
    let mut send = acknowledge_capture(tx, 17);
    tokio::select! {
        biased;
        result = &mut send => panic!("full queue completed: {result:?}"),
        () = std::future::ready(()) => {}
    }
    rx.close();
    assert_eq!(send.await.unwrap_err(), "Turn event writer is no longer running.");
    assert!(matches!(rx.recv().await, Some(TurnCommand::LeaseLost)));
}
