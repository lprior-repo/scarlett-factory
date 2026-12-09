//! The caller-owned authority a turn stores under: its thread and the
//! resource it is authorized for, plus the run fence its writes claim.

use mastra_pg::controller_turn_messages::TurnScope;
use mastra_pg::workflow_write_fence::RunWriteFence;

/// The thread and authorized resource a turn's rows are scoped to, owned so
/// the blocking lane can move it across threads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnStoreScope {
    thread_id: String,
    resource_id: String,
}

impl TurnStoreScope {
    /// The scope naming `thread_id` under the resource `resource_id`.
    pub fn new(thread_id: impl Into<String>, resource_id: impl Into<String>) -> Self {
        Self {
            thread_id: thread_id.into(),
            resource_id: resource_id.into(),
        }
    }

    /// The thread the turn stores under.
    #[must_use]
    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    /// The resource the turn is authorized for.
    #[must_use]
    pub fn resource_id(&self) -> &str {
        &self.resource_id
    }

    /// The borrowed scoped read/write authority.
    #[must_use]
    pub fn turn_scope(&self) -> TurnScope<'_> {
        TurnScope {
            thread_id: &self.thread_id,
            resource_id: &self.resource_id,
        }
    }
}

/// The ownership identity of one workflow run, owned for the blocking lane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunFence {
    run_id: String,
    generation: i64,
    owner_id: String,
}

impl RunFence {
    /// The fence for `run_id` at `generation`, owned by `owner_id`.
    pub fn new(run_id: impl Into<String>, generation: i64, owner_id: impl Into<String>) -> Self {
        Self {
            run_id: run_id.into(),
            generation,
            owner_id: owner_id.into(),
        }
    }

    /// The borrowed fence the save claims under.
    #[must_use]
    pub fn run_write_fence(&self) -> RunWriteFence<'_> {
        RunWriteFence {
            run_id: &self.run_id,
            generation: self.generation,
            owner_id: &self.owner_id,
        }
    }
}