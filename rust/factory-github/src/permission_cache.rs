//! TTL-bounded collaborator permission cache (`#collaboratorPermissionCache` in `integration.js`).
//!
//! Mirrors JS `Map` semantics: re-setting a key keeps its insertion position, and eviction
//! removes the oldest-inserted key once the size exceeds the bound. Errors are never stored.

use std::collections::{BTreeMap, HashMap};

/// Reuse window for one lookup (`COLLABORATOR_PERMISSION_CACHE_TTL_MS`).
pub const TTL_MS: u64 = 1_800_000;
/// Entry bound (`COLLABORATOR_PERMISSION_CACHE_MAX_ENTRIES`).
pub const MAX_ENTRIES: usize = 1_000;

struct Entry {
    seq: u64,
    permission: Option<String>,
    expires_at_ms: u64,
}

/// `installationId:owner/repo:login` → permission, with JS-compatible insertion order.
#[derive(Default)]
pub struct PermissionCache {
    entries: HashMap<String, Entry>,
    order: BTreeMap<u64, String>,
    next_seq: u64,
}

impl PermissionCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Cached permission when still fresh (`expiresAt > now`). An expired entry is removed.
    pub fn get(&mut self, key: &str, now_ms: u64) -> Option<Option<String>> {
        let fresh = self.entries.get(key)?.expires_at_ms > now_ms;
        if fresh {
            return self.entries.get(key).map(|entry| entry.permission.clone());
        }
        self.remove(key);
        None
    }

    /// Stores a permission, refreshing its expiry; a new key evicts the oldest entry past the bound.
    pub fn set(&mut self, key: &str, permission: Option<String>, now_ms: u64) {
        let expires_at_ms = now_ms.saturating_add(TTL_MS);
        if let Some(entry) = self.entries.get_mut(key) {
            entry.permission = permission;
            entry.expires_at_ms = expires_at_ms;
            return;
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.order.insert(seq, key.to_owned());
        self.entries.insert(
            key.to_owned(),
            Entry {
                seq,
                permission,
                expires_at_ms,
            },
        );
        if self.entries.len() > MAX_ENTRIES
            && let Some((_, oldest)) = self.order.pop_first()
        {
            self.entries.remove(&oldest);
        }
    }

    /// Number of stored entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the cache holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn remove(&mut self, key: &str) {
        if let Some(entry) = self.entries.remove(key) {
            self.order.remove(&entry.seq);
        }
    }
}
