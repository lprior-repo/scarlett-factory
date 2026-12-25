//! The in-memory store passes the store contract.

use std::sync::Arc;

use store::MemoryRunStore;
use testkit::run_store::{conformance, stale_owner_conformance};

#[tokio::test]
async fn the_memory_store_conforms() {
    conformance(|| Arc::new(MemoryRunStore::new())).await;
    let store = MemoryRunStore::new();
    stale_owner_conformance(&store, |key| store.release(key)).await;
}
