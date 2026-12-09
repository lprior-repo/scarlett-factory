use std::error::Error;
use std::fmt;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, watch, OwnedSemaphorePermit, Semaphore, TryAcquireError};
use tokio::task::{Id, JoinError, JoinSet};

pub type CancelFlag = Arc<AtomicBool>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScmEditorTextWorkConfig {
    max_accepted: NonZeroUsize,
    max_workers: NonZeroUsize,
}

impl ScmEditorTextWorkConfig {
    pub fn new(max_accepted: usize, max_workers: usize) -> Result<Self, ConfigError> {
        let max_accepted = NonZeroUsize::new(max_accepted).ok_or(ConfigError::ZeroAcceptedLimit)?;
        let max_workers = NonZeroUsize::new(max_workers).ok_or(ConfigError::ZeroWorkerLimit)?;
        if max_workers > max_accepted {
            return Err(ConfigError::WorkersExceedAcceptedLimit);
        }
        if max_accepted.get() > Semaphore::MAX_PERMITS {
            return Err(ConfigError::AcceptedLimitExceedsSemaphoreLimit);
        }
        Ok(Self {
            max_accepted,
            max_workers,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigError {
    ZeroAcceptedLimit,
    ZeroWorkerLimit,
    WorkersExceedAcceptedLimit,
    AcceptedLimitExceedsSemaphoreLimit,
    ResourceReservationFailed,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroAcceptedLimit => formatter.write_str("accepted work limit must be positive"),
            Self::ZeroWorkerLimit => formatter.write_str("worker limit must be positive"),
            Self::WorkersExceedAcceptedLimit => {
                formatter.write_str("worker limit exceeds accepted work limit")
            }
            Self::AcceptedLimitExceedsSemaphoreLimit => {
                formatter.write_str("accepted work limit exceeds Tokio semaphore limit")
            }
            Self::ResourceReservationFailed => {
                formatter.write_str("unable to reserve bounded supervisor state")
            }
        }
    }
}

impl Error for ConfigError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdmissionError {
    Full,
    Closing,
}

impl fmt::Display for AdmissionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full => formatter.write_str("SCM editor text work capacity is full"),
            Self::Closing => formatter.write_str("SCM editor text work intake is closing"),
        }
    }
}

impl Error for AdmissionError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FinishedSignalLost;

impl fmt::Display for FinishedSignalLost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SCM editor text supervisor ended before signaling completion")
    }
}

impl Error for FinishedSignalLost {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShutdownStartLost;

impl fmt::Display for ShutdownStartLost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SCM editor text supervisor ended before beginning shutdown")
    }
}

impl Error for ShutdownStartLost {}


#[must_use]
pub struct AcceptedScmEditorTextWork<T, E> {
    finished: oneshot::Receiver<ScmEditorTextCompletion<T, E>>,
}

impl<T, E> AcceptedScmEditorTextWork<T, E> {
    pub async fn finished(self) -> Result<ScmEditorTextCompletion<T, E>, FinishedSignalLost> {
        match self.finished.await {
            Ok(completion) => Ok(completion),
            Err(_) => Err(FinishedSignalLost),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum ScmEditorTextCompletion<T, E> {
    Completed(Result<T, E>),
    CancelledBeforeStart,
    JoinFailure(JoinFailureKind),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JoinFailureKind {
    Panicked,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DrainReport {
    pub accepted: u64,
    pub completed: u64,
    pub failed: u64,
    pub cancelled: u64,
    pub panicked: u64,
    pub join_cancelled: u64,
    pub completion_receivers_dropped: u64,
    pub supervision_invariant_failures: u64,
    pub remaining: usize,
}

pub struct ScmEditorTextSupervisorFailure {
    pub report: DrainReport,
    pub join_errors: Vec<JoinError>,
}

impl fmt::Debug for ScmEditorTextSupervisorFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ScmEditorTextSupervisorFailure")
            .field("report", &self.report)
            .field("join_errors", &self.join_errors)
            .finish()
    }
}

impl fmt::Display for ScmEditorTextSupervisorFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "SCM editor text supervision ended with {} join errors and {} invariant failures",
            self.join_errors.len(),
            self.report.supervision_invariant_failures
        )
    }
}

impl Error for ScmEditorTextSupervisorFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.join_errors
            .first()
            .map(|error| error as &(dyn Error + 'static))
    }
}

struct QueuedWork<I, T, E> {
    input: I,
    cancellation: CancelFlag,
    finished: oneshot::Sender<ScmEditorTextCompletion<T, E>>,
    permit: OwnedSemaphorePermit,
}

struct AdmissionGate<I, T, E> {
    closed: bool,
    sender: mpsc::Sender<QueuedWork<I, T, E>>,
    permits: Arc<Semaphore>,
    shutdown: watch::Sender<bool>,
}

pub struct ScmEditorTextAdmission<I, T, E> {
    gate: Arc<Mutex<AdmissionGate<I, T, E>>>,
    shutdown_started: watch::Receiver<bool>,
}

impl<I, T, E> Clone for ScmEditorTextAdmission<I, T, E> {
    fn clone(&self) -> Self {
        Self {
            gate: Arc::clone(&self.gate),
            shutdown_started: self.shutdown_started.clone(),
        }
    }
}

impl<I, T, E> ScmEditorTextAdmission<I, T, E>
where
    I: Send + 'static,
    T: Send + 'static,
    E: Send + 'static,
{
    pub fn try_submit(
        &self,
        input: I,
        cancellation: CancelFlag,
    ) -> Result<AcceptedScmEditorTextWork<T, E>, AdmissionError> {
        let gate = match self.gate.lock() {
            Ok(gate) => gate,
            Err(poisoned) => poisoned.into_inner(),
        };
        if gate.closed {
            return Err(AdmissionError::Closing);
        }
        let permit = match Arc::clone(&gate.permits).try_acquire_owned() {
            Ok(permit) => permit,
            Err(TryAcquireError::NoPermits) => return Err(AdmissionError::Full),
            Err(TryAcquireError::Closed) => return Err(AdmissionError::Closing),
        };
        let (finished, completion) = oneshot::channel();
        let queued = QueuedWork {
            input,
            cancellation,
            finished,
            permit,
        };
        match gate.sender.try_send(queued) {
            Ok(()) => Ok(AcceptedScmEditorTextWork {
                finished: completion,
            }),
            Err(TrySendError::Full(_)) => Err(AdmissionError::Full),
            Err(TrySendError::Closed(_)) => Err(AdmissionError::Closing),
        }
    }

    pub fn close(&self) {
        let mut gate = match self.gate.lock() {
            Ok(gate) => gate,
            Err(poisoned) => poisoned.into_inner(),
        };
        if !gate.closed {
            gate.closed = true;
            gate.permits.close();
            let _previous = gate.shutdown.send_replace(true);
        }
    }

    pub async fn wait_for_shutdown_started(&self) -> Result<(), ShutdownStartLost> {
        let mut started = self.shutdown_started.clone();
        if *started.borrow() {
            return Ok(());
        }
        match started.changed().await {
            Ok(()) if *started.borrow() => Ok(()),
            Ok(()) | Err(_) => Err(ShutdownStartLost),
        }
    }
}

pub struct ScmEditorTextSupervisor<I, T, E, F> {
    receiver: mpsc::Receiver<QueuedWork<I, T, E>>,
    shutdown: watch::Receiver<bool>,
    shutdown_started: watch::Sender<bool>,
    permits: Arc<Semaphore>,
    run: Arc<F>,
    max_workers: usize,
    active: Vec<ActiveWork<T, E>>,
    join_errors: Vec<JoinError>,
}

struct ActiveWork<T, E> {
    id: Id,
    cancellation: CancelFlag,
    finished: oneshot::Sender<ScmEditorTextCompletion<T, E>>,
    permit: OwnedSemaphorePermit,
}

pub type ScmEditorTextWorkEndpoints<I, T, E, F> = (
    ScmEditorTextAdmission<I, T, E>,
    ScmEditorTextSupervisor<I, T, E, F>,
);

pub fn bounded_scm_editor_text_work<I, T, E, F>(
    config: ScmEditorTextWorkConfig,
    run: F,
) -> Result<ScmEditorTextWorkEndpoints<I, T, E, F>, ConfigError>
where
    I: Send + 'static,
    T: Send + 'static,
    E: Send + 'static,
    F: Fn(I, CancelFlag) -> Result<T, E> + Send + Sync + 'static,
{
    let mut active = Vec::new();
    active
        .try_reserve_exact(config.max_workers.get())
        .map_err(|_| ConfigError::ResourceReservationFailed)?;
    let mut join_errors = Vec::new();
    join_errors
        .try_reserve_exact(config.max_workers.get())
        .map_err(|_| ConfigError::ResourceReservationFailed)?;
    let (sender, receiver) = mpsc::channel(config.max_accepted.get());
    let permits = Arc::new(Semaphore::new(config.max_accepted.get()));
    let (shutdown, shutdown_receiver) = watch::channel(false);
    let (shutdown_started, shutdown_started_receiver) = watch::channel(false);
    let admission = ScmEditorTextAdmission {
        gate: Arc::new(Mutex::new(AdmissionGate {
            closed: false,
            sender,
            permits: Arc::clone(&permits),
            shutdown,
        })),
        shutdown_started: shutdown_started_receiver,
    };
    let supervisor = ScmEditorTextSupervisor {
        receiver,
        shutdown: shutdown_receiver,
        shutdown_started,
        permits,
        run: Arc::new(run),
        max_workers: config.max_workers.get(),
        active,
        join_errors,
    };
    Ok((admission, supervisor))
}

impl<I, T, E, F> ScmEditorTextSupervisor<I, T, E, F>
where
    I: Send + 'static,
    T: Send + 'static,
    E: Send + 'static,
    F: Fn(I, CancelFlag) -> Result<T, E> + Send + Sync + 'static,
{
    pub async fn run(mut self) -> Result<DrainReport, ScmEditorTextSupervisorFailure> {
        let mut tasks = JoinSet::new();
        let mut report = DrainReport::default();
        let mut closing = false;
        loop {
            if closing && tasks.is_empty() {
                break;
            }
            tokio::select! {
                biased;
                changed = self.shutdown.changed(), if !closing => {
                    if changed.is_err() || *self.shutdown.borrow() {
                        self.close_and_cancel(&mut report);
                        closing = true;
                    }
                }
                joined = tasks.join_next_with_id(), if !tasks.is_empty() => {
                    match joined {
                        Some(joined) => {
                            let failed = self.handle_join(joined, &mut report);
                            if failed && !closing {
                                self.close_and_cancel(&mut report);
                                closing = true;
                            }
                        }
                        None => {
                            report.supervision_invariant_failures = report
                                .supervision_invariant_failures
                                .saturating_add(1);
                            if !closing {
                                self.close_and_cancel(&mut report);
                                closing = true;
                            }
                        }
                    }
                }
                queued = self.receiver.recv(), if !closing && self.active.len() < self.max_workers => {
                    match queued {
                        Some(queued) => self.start_work(queued, &mut tasks, &mut report),
                        None => {
                            self.close_and_cancel(&mut report);
                            closing = true;
                        }
                    }
                }
            }
        }
        report.remaining = self.active.len();
        if self.join_errors.is_empty() && report.supervision_invariant_failures == 0 {
            Ok(report)
        } else {
            Err(ScmEditorTextSupervisorFailure {
                report,
                join_errors: self.join_errors,
            })
        }
    }

    fn close_and_cancel(&mut self, report: &mut DrainReport) {
        begin_shutdown(
            &mut self.receiver,
            &self.permits,
            &mut self.active,
            report,
            &self.shutdown_started,
        );
    }

    fn start_work(
        &mut self,
        queued: QueuedWork<I, T, E>,
        tasks: &mut JoinSet<ScmEditorTextCompletion<T, E>>,
        report: &mut DrainReport,
    ) {
        report.accepted = report.accepted.saturating_add(1);
        if queued.cancellation.load(Ordering::Acquire) {
            drop(queued.permit);
            report.cancelled = report.cancelled.saturating_add(1);
            deliver_completion(
                queued.finished,
                ScmEditorTextCompletion::CancelledBeforeStart,
                report,
            );
            return;
        }
        let cancellation_for_worker = Arc::clone(&queued.cancellation);
        let runner = Arc::clone(&self.run);
        let task_id = tasks.spawn_blocking(move || {
            if cancellation_for_worker.load(Ordering::Acquire) {
                ScmEditorTextCompletion::CancelledBeforeStart
            } else {
                ScmEditorTextCompletion::Completed((runner.as_ref())(
                    queued.input,
                    cancellation_for_worker,
                ))
            }
        });
        self.active.push(ActiveWork {
            id: task_id.id(),
            cancellation: queued.cancellation,
            finished: queued.finished,
            permit: queued.permit,
        });
    }

    fn handle_join(
        &mut self,
        joined: Result<(Id, ScmEditorTextCompletion<T, E>), JoinError>,
        report: &mut DrainReport,
    ) -> bool {
        match joined {
            Ok((id, completion)) => match take_active(&mut self.active, id) {
                Some(active) => {
                    drop(active.permit);
                    record_completion(&completion, report);
                    deliver_completion(active.finished, completion, report);
                    false
                }
                None => {
                    report.supervision_invariant_failures = report
                        .supervision_invariant_failures
                        .saturating_add(1);
                    true
                }
            },
            Err(error) => {
                let id = error.id();
                let failure_kind = if error.is_panic() {
                    JoinFailureKind::Panicked
                } else {
                    JoinFailureKind::Cancelled
                };
                match take_active(&mut self.active, id) {
                    Some(active) => {
                        drop(active.permit);
                        record_join_failure(failure_kind, report);
                        deliver_completion(
                            active.finished,
                            ScmEditorTextCompletion::JoinFailure(failure_kind),
                            report,
                        );
                    }
                    None => {
                        report.supervision_invariant_failures = report
                            .supervision_invariant_failures
                            .saturating_add(1);
                    }
                }
                self.join_errors.push(error);
                true
            }
        }
    }
}


fn take_active<T, E>(active: &mut Vec<ActiveWork<T, E>>, id: Id) -> Option<ActiveWork<T, E>> {
    let position = active.iter().position(|work| work.id == id)?;
    Some(active.swap_remove(position))
}

fn record_completion<T, E>(completion: &ScmEditorTextCompletion<T, E>, report: &mut DrainReport) {
    match completion {
        ScmEditorTextCompletion::Completed(Ok(_)) => {
            report.completed = report.completed.saturating_add(1);
        }
        ScmEditorTextCompletion::Completed(Err(_)) => {
            report.completed = report.completed.saturating_add(1);
            report.failed = report.failed.saturating_add(1);
        }
        ScmEditorTextCompletion::CancelledBeforeStart => {
            report.cancelled = report.cancelled.saturating_add(1);
        }
        ScmEditorTextCompletion::JoinFailure(kind) => record_join_failure(*kind, report),
    }
}

fn record_join_failure(kind: JoinFailureKind, report: &mut DrainReport) {
    match kind {
        JoinFailureKind::Panicked => report.panicked = report.panicked.saturating_add(1),
        JoinFailureKind::Cancelled => {
            report.join_cancelled = report.join_cancelled.saturating_add(1)
        }
    }
}

fn deliver_completion<T, E>(
    finished: oneshot::Sender<ScmEditorTextCompletion<T, E>>,
    completion: ScmEditorTextCompletion<T, E>,
    report: &mut DrainReport,
) {
    if let Err(_completion) = finished.send(completion) {
        report.completion_receivers_dropped = report.completion_receivers_dropped.saturating_add(1);
    }
}

fn begin_shutdown<I, T, E>(
    receiver: &mut mpsc::Receiver<QueuedWork<I, T, E>>,
    permits: &Semaphore,
    active: &mut [ActiveWork<T, E>],
    report: &mut DrainReport,
    shutdown_started: &watch::Sender<bool>,
) {
    permits.close();
    receiver.close();
    while let Ok(queued) = receiver.try_recv() {
        report.accepted = report.accepted.saturating_add(1);
        queued.cancellation.store(true, Ordering::Release);
        drop(queued.permit);
        report.cancelled = report.cancelled.saturating_add(1);
        deliver_completion(
            queued.finished,
            ScmEditorTextCompletion::CancelledBeforeStart,
            report,
        );
    }
    active
        .iter()
        .for_each(|work| work.cancellation.store(true, Ordering::Release));
    let _previous = shutdown_started.send_replace(true);
}
