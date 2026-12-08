//! Failures of the stores and engines a board move reads and writes through. The original throws
//! `WorkItemUpdateConflictError` for a row that moved under the write; every other failure is
//! carried as its message.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyError {
    /// The row changed under the write (`WorkItemUpdateConflictError`).
    Conflict,
    /// Any other failure, with the message the original would surface.
    Failed(String),
}
