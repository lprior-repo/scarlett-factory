use std::collections::{BTreeMap, HashMap};

pub const TTL_MS: u64 = 1_800_000;
pub const MAX_ENTRIES: usize = 1_000;

struct Entry {
    seq: u64,
    permission: Option<String>,
    expires_at_ms: u64,
}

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

    pub fn get(&mut self, key: &str, now_ms: u64) -> Option<Option<String>> {
        let fresh = self.entries.get(key)?.expires_at_ms > now_ms;
        if fresh {
            return self.entries.get(key).map(|entry| entry.permission.clone());
        }
        self.remove(key);
        None
    }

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

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn remove(&mut self, key: &str) {
        if let Some(entry) = self.entries.remove(key) {
            self.order.remove(&entry.seq);
        }
    }
}
