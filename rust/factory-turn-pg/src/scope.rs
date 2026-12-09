use mastra_pg::controller_turn_messages::TurnScope;
use mastra_pg::workflow_write_fence::RunWriteFence;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnStoreScope {
    thread_id: String,
    resource_id: String,
}

impl TurnStoreScope {
    pub fn new(thread_id: impl Into<String>, resource_id: impl Into<String>) -> Self {
        Self {
            thread_id: thread_id.into(),
            resource_id: resource_id.into(),
        }
    }

    #[must_use]
    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    #[must_use]
    pub fn resource_id(&self) -> &str {
        &self.resource_id
    }

    #[must_use]
    pub fn turn_scope(&self) -> TurnScope<'_> {
        TurnScope {
            thread_id: &self.thread_id,
            resource_id: &self.resource_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunFence {
    run_id: String,
    generation: i64,
    owner_id: String,
}

impl RunFence {
    pub fn new(run_id: impl Into<String>, generation: i64, owner_id: impl Into<String>) -> Self {
        Self {
            run_id: run_id.into(),
            generation,
            owner_id: owner_id.into(),
        }
    }

    #[must_use]
    pub fn run_write_fence(&self) -> RunWriteFence<'_> {
        RunWriteFence {
            run_id: &self.run_id,
            generation: self.generation,
            owner_id: &self.owner_id,
        }
    }
}
