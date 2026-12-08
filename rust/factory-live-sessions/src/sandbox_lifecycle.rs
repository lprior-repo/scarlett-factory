//! The `MastraSandbox` lifecycle state machine of `@mastra/core` (`workspace` dist):
//! `start` runs the provider start, then `onStart` with the status already `running`;
//! `stop` and `destroy` run their hook before the provider call; `destroy` from `pending`
//! skips both hooks; `reset` tears the provider down and leaves the sandbox `stopped`.
//!
//! The JS in-flight promise coalescing (`_startPromise`, `_destroyPromise`) is not modeled:
//! calls run one at a time. The provider and hooks are host traits, so a real sandbox or a
//! fake one plugs in the same way.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pending,
    Starting,
    Running,
    Stopping,
    Stopped,
    Destroying,
    Destroyed,
    Error,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Destroying => "destroying",
            Self::Destroyed => "destroyed",
            Self::Error => "error",
        }
    }
}

/// How the provider start acquired the VM: a fresh one, or an existing one reconnected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Created,
    Connected,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Connected => "connected",
        }
    }
}

/// The sandbox's own provider calls (`start`, `stop`, `destroy`); a failure carries its message.
pub trait Provider {
    fn start(&mut self) -> Result<Outcome, String>;
    fn stop(&mut self) -> Result<(), String>;
    fn destroy(&mut self) -> Result<(), String>;
}

/// The host hooks, each observing the status the sandbox holds while the hook runs.
pub trait Hooks {
    fn on_start(&mut self, status: Status, outcome: Outcome) -> Result<(), String>;
    fn on_stop(&mut self, status: Status) -> Result<(), String>;
    fn on_destroy(&mut self, status: Status) -> Result<(), String>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum LifecycleError {
    StartDestroyed,
    ResetDestroyed,
    OnStartFailed { id: String, detail: String },
    Hook(String),
    Provider(String),
}

impl fmt::Display for LifecycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StartDestroyed => f.write_str("Cannot start a destroyed sandbox"),
            Self::ResetDestroyed => f.write_str("Cannot reset a destroyed sandbox"),
            Self::OnStartFailed { id, detail } => {
                write!(f, "Sandbox '{id}' onStart hook failed: {detail}")
            }
            Self::Hook(detail) | Self::Provider(detail) => f.write_str(detail),
        }
    }
}

#[derive(Debug)]
pub struct Lifecycle {
    id: String,
    status: Status,
}

impl Lifecycle {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            status: Status::Pending,
        }
    }

    pub fn status(&self) -> Status {
        self.status
    }

    /// Starts the sandbox. A running sandbox reports `connected` without running hooks.
    pub fn start(
        &mut self,
        provider: &mut impl Provider,
        hooks: &mut impl Hooks,
    ) -> Result<Outcome, LifecycleError> {
        if self.status == Status::Running {
            return Ok(Outcome::Connected);
        }
        if self.status == Status::Destroyed {
            return Err(LifecycleError::StartDestroyed);
        }
        self.status = Status::Starting;
        let outcome = match provider.start() {
            Ok(outcome) => outcome,
            Err(detail) => {
                self.status = Status::Error;
                return Err(LifecycleError::Provider(detail));
            }
        };
        self.status = Status::Running;
        if let Err(detail) = hooks.on_start(self.status, outcome) {
            self.status = Status::Error;
            return Err(LifecycleError::OnStartFailed {
                id: self.id.clone(),
                detail,
            });
        }
        Ok(outcome)
    }

    /// Stops the sandbox; a stopped sandbox is left as it is.
    pub fn stop(
        &mut self,
        provider: &mut impl Provider,
        hooks: &mut impl Hooks,
    ) -> Result<(), LifecycleError> {
        if self.status == Status::Stopped {
            return Ok(());
        }
        self.status = Status::Stopping;
        let result = hooks
            .on_stop(self.status)
            .map_err(LifecycleError::Hook)
            .and_then(|()| provider.stop().map_err(LifecycleError::Provider));
        self.settle(result, Status::Stopped)
    }

    /// Destroys the sandbox. A `pending` sandbox was never provisioned, so it skips both
    /// the hook and the provider call.
    pub fn destroy(
        &mut self,
        provider: &mut impl Provider,
        hooks: &mut impl Hooks,
    ) -> Result<(), LifecycleError> {
        match self.status {
            Status::Destroyed => return Ok(()),
            Status::Pending => {
                self.status = Status::Destroyed;
                return Ok(());
            }
            _ => {}
        }
        self.status = Status::Destroying;
        let result = hooks
            .on_destroy(self.status)
            .map_err(LifecycleError::Hook)
            .and_then(|()| provider.destroy().map_err(LifecycleError::Provider));
        self.settle(result, Status::Destroyed)
    }

    /// Tears down the provider without running the destroy hook; the sandbox is `stopped`
    /// afterwards, ready to start again.
    pub fn reset(&mut self, provider: &mut impl Provider) -> Result<(), LifecycleError> {
        if self.status == Status::Destroyed {
            return Err(LifecycleError::ResetDestroyed);
        }
        let result = provider.destroy().map_err(LifecycleError::Provider);
        self.settle(result, Status::Stopped)
    }

    fn settle(
        &mut self,
        result: Result<(), LifecycleError>,
        done: Status,
    ) -> Result<(), LifecycleError> {
        match result {
            Ok(()) => {
                self.status = done;
                Ok(())
            }
            Err(error) => {
                self.status = Status::Error;
                Err(error)
            }
        }
    }
}
