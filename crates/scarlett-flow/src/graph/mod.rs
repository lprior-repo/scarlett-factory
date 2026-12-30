mod digest;
mod growth;
pub mod live;
mod model;
pub(crate) mod snapshot;

pub use crate::check::CheckedGraph;
pub use crate::ids::{EdgeId, NodeId, ScopeId};
pub use live::{Growth, LiveGraph};
pub use model::*;

pub(crate) fn fingerprint(graph: &Graph) -> Result<[u8; 32], String> {
    digest::fingerprint(graph)
}
