//! Keeps large step results in the run's store, once each.
//!
//! A fork gives every branch a copy of the run's context, and a loop gives
//! the next fork the last one's results. Without this the copies hold each
//! other and grow with every lap. Petri leaves a `blob://` name in the
//! context instead, and its steps look the value up when they need it.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use async_trait::async_trait;
use attractor_steps::BlobStore;
use attractor_steps::blobs::{BLOB_REF_PREFIX, BlobError};
use execution::host::stored_state;
use store::{Access, Digest, LogId, OwnerId, RunKey, RunLogs, RunStore, StoreError};

use crate::RunError;

/// The store of one run, which remembers the writer it handed out.
pub(crate) struct Values {
    store: Arc<dyn RunStore>,
    writer: Mutex<Option<Weak<dyn RunLogs>>>,
}

impl Values {
    pub fn new(store: Arc<dyn RunStore>) -> Self {
        let writer = Mutex::default();
        Self { store, writer }
    }

    fn logs(&self, digest: &str) -> Result<Arc<dyn RunLogs>, BlobError> {
        let writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        writer
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or_else(|| failed(digest, "the run is not open"))
    }
}

fn failed(digest: &str, problem: impl ToString) -> BlobError {
    BlobError::Store {
        digest: digest.to_owned(),
        message: problem.to_string(),
    }
}

#[async_trait]
impl RunStore for Values {
    async fn open(&self, key: &RunKey, access: Access) -> Result<Arc<dyn RunLogs>, StoreError> {
        let writes = access != Access::Read;
        let logs = self.store.open(key, access).await?;
        if writes {
            let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
            *writer = Some(Arc::downgrade(&logs));
        }
        Ok(logs)
    }
}

#[async_trait]
impl BlobStore for Values {
    async fn put(&self, bytes: &[u8]) -> Result<String, BlobError> {
        let digest = self.logs("new")?.put_blob(bytes).await;
        digest
            .map(Digest::to_hex)
            .map_err(|error| failed("new", error))
    }

    async fn get(&self, digest: &str) -> Result<Option<Vec<u8>>, BlobError> {
        let name = digest.parse().map_err(|error| failed(digest, error))?;
        let bytes = self.logs(digest)?.get_blob(name).await;
        bytes.map_err(|error| failed(digest, error))
    }
}

/// Gives the run `to` every value of `from` that it names, and every value
/// those name.
pub(crate) async fn copy(
    store: &dyn RunStore,
    from: &dyn RunLogs,
    to: &RunKey,
) -> Result<(), RunError> {
    let owner = OwnerId::mint();
    let to = store.open(to, Access::Write { owner }).await?;
    let state = stored_state(&*to).await?;
    let executions = state.executions.keys().copied().map(LogId::Execution);
    let mut names = Vec::new();
    for log in std::iter::once(LogId::Coordinator).chain(executions) {
        for record in to.read(&log).await? {
            names.extend(named_in(&record.record.to_string()));
        }
    }
    let mut copied = HashSet::new();
    while let Some(name) = names.pop() {
        if !copied.insert(name) {
            continue;
        }
        if let Some(bytes) = from.get_blob(name).await? {
            names.extend(named_in(&String::from_utf8_lossy(&bytes)));
            to.put_blob(&bytes).await?;
        }
    }
    Ok(())
}

fn named_in(text: &str) -> Vec<Digest> {
    let after = text.split(BLOB_REF_PREFIX).skip(1);
    after
        .filter_map(|rest| rest.get(..64)?.parse().ok())
        .collect()
}
