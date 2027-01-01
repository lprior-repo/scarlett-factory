use std::collections::HashMap;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use thiserror::Error;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalEntry {
    pub entry_type: String,
    pub name: String,
    pub payload: Vec<u8>,
}

impl JournalEntry {
    pub fn new(
        entry_type: impl Into<String>,
        name: impl Into<String>,
        payload: impl Into<Vec<u8>>,
    ) -> Self {
        Self {
            entry_type: entry_type.into(),
            name: name.into(),
            payload: payload.into(),
        }
    }

    pub fn payload_hash(&self) -> [u8; 32] {
        Sha256::digest(self.payload.as_slice()).into()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ReplayMismatch {
    #[error("journal entry {index} type mismatch: expected {expected}, got {actual}")]
    EntryType {
        index: usize,
        expected: String,
        actual: String,
    },
    #[error("journal entry {index} name mismatch: expected {expected}, got {actual}")]
    Name {
        index: usize,
        expected: String,
        actual: String,
    },
    #[error("journal entry {index} payload hash mismatch")]
    PayloadHash {
        index: usize,
        expected: [u8; 32],
        actual: [u8; 32],
    },
    #[error("recorded journal entry {index} is missing")]
    MissingRecordedEntry { index: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayOutcome {
    Replayed { index: usize },
    Recorded { index: usize },
}

#[derive(Clone, Debug)]
pub struct JournalCursor {
    entries: Vec<JournalEntry>,
    recorded_len: usize,
    position: usize,
}

impl JournalCursor {
    pub fn new(recorded: Vec<JournalEntry>) -> Self {
        let recorded_len = recorded.len();
        Self {
            entries: recorded,
            recorded_len,
            position: 0,
        }
    }

    pub fn next(&mut self, entry: JournalEntry) -> Result<ReplayOutcome, ReplayMismatch> {
        let index = self.position;
        if index < self.recorded_len {
            let expected = self
                .entries
                .get(index)
                .ok_or(ReplayMismatch::MissingRecordedEntry { index })?;
            Self::verify(index, expected, &entry)?;
            self.position = index + 1;
            return Ok(ReplayOutcome::Replayed { index });
        }
        self.entries.push(entry);
        self.position = index + 1;
        Ok(ReplayOutcome::Recorded { index })
    }

    fn verify(
        index: usize,
        expected: &JournalEntry,
        actual: &JournalEntry,
    ) -> Result<(), ReplayMismatch> {
        if expected.entry_type != actual.entry_type {
            return Err(ReplayMismatch::EntryType {
                index,
                expected: expected.entry_type.clone(),
                actual: actual.entry_type.clone(),
            });
        }
        if expected.name != actual.name {
            return Err(ReplayMismatch::Name {
                index,
                expected: expected.name.clone(),
                actual: actual.name.clone(),
            });
        }
        let expected_hash = expected.payload_hash();
        let actual_hash = actual.payload_hash();
        if expected_hash != actual_hash {
            return Err(ReplayMismatch::PayloadHash {
                index,
                expected: expected_hash,
                actual: actual_hash,
            });
        }
        Ok(())
    }

    pub fn entries(&self) -> &[JournalEntry] {
        &self.entries
    }

    pub fn recorded_len(&self) -> usize {
        self.recorded_len
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn is_live(&self) -> bool {
        self.position >= self.recorded_len
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalResult {
    Success(Vec<u8>),
    Failure(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdempotencyDecision {
    Execute,
    Duplicate,
    Completed(TerminalResult),
}

#[derive(Clone, Debug)]
enum LedgerState {
    InFlight,
    Terminal(TerminalResult),
}

#[derive(Clone, Debug)]
struct LedgerEntry {
    expires_at: Option<Instant>,
    state: LedgerState,
}

impl LedgerEntry {
    fn is_expired(&self, now: Instant) -> bool {
        self.expires_at.is_some_and(|expires_at| now >= expires_at)
    }
}

#[derive(Debug)]
pub struct IdempotencyLedger {
    ttl: Duration,
    entries: HashMap<String, LedgerEntry>,
}

impl IdempotencyLedger {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: HashMap::new(),
        }
    }

    pub fn start(&mut self, key: impl Into<String>, now: Instant) -> IdempotencyDecision {
        self.expire(now);
        let expires_at = self.expires_at(now);
        let key = key.into();
        match self.entries.get(&key) {
            Some(entry) => match &entry.state {
                LedgerState::InFlight => IdempotencyDecision::Duplicate,
                LedgerState::Terminal(result) => IdempotencyDecision::Completed(result.clone()),
            },
            None => {
                self.entries.insert(
                    key,
                    LedgerEntry {
                        expires_at,
                        state: LedgerState::InFlight,
                    },
                );
                IdempotencyDecision::Execute
            }
        }
    }

    pub fn complete(&mut self, key: impl Into<String>, result: TerminalResult, now: Instant) {
        self.expire(now);
        let expires_at = self.expires_at(now);
        self.entries.insert(
            key.into(),
            LedgerEntry {
                expires_at,
                state: LedgerState::Terminal(result),
            },
        );
    }

    pub fn expire(&mut self, now: Instant) {
        self.entries.retain(|_, entry| !entry.is_expired(now));
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn expires_at(&self, now: Instant) -> Option<Instant> {
        now.checked_add(self.ttl)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(entry_type: &str, name: &str, payload: &[u8]) -> JournalEntry {
        JournalEntry::new(entry_type, name, payload.to_vec())
    }

    #[test]
    fn exact_replay_verifies_the_recorded_prefix() {
        let first = entry("run", "first", b"one");
        let second = entry("call", "second", b"two");
        let mut cursor = JournalCursor::new(vec![first.clone(), second.clone()]);

        assert_eq!(cursor.next(first), Ok(ReplayOutcome::Replayed { index: 0 }));
        assert!(!cursor.is_live());
        assert_eq!(
            cursor.next(second),
            Ok(ReplayOutcome::Replayed { index: 1 })
        );
        assert!(cursor.is_live());
    }

    #[test]
    fn mismatch_detection_covers_type_name_and_payload_hash() {
        let recorded = entry("run", "same", b"recorded");

        let mut type_cursor = JournalCursor::new(vec![recorded.clone()]);
        assert!(matches!(
            type_cursor.next(entry("call", "same", b"recorded")),
            Err(ReplayMismatch::EntryType { index: 0, .. })
        ));
        assert_eq!(type_cursor.position(), 0);

        let mut name_cursor = JournalCursor::new(vec![recorded.clone()]);
        assert!(matches!(
            name_cursor.next(entry("run", "different", b"recorded")),
            Err(ReplayMismatch::Name { index: 0, .. })
        ));
        assert_eq!(name_cursor.position(), 0);

        let mut hash_cursor = JournalCursor::new(vec![recorded]);
        assert!(matches!(
            hash_cursor.next(entry("run", "same", b"changed")),
            Err(ReplayMismatch::PayloadHash { index: 0, .. })
        ));
        assert_eq!(hash_cursor.position(), 0);
    }

    #[test]
    fn cursor_records_entries_after_the_recorded_prefix() {
        let recorded = entry("run", "recorded", b"one");
        let live = entry("run", "live", b"two");
        let mut cursor = JournalCursor::new(vec![recorded.clone()]);

        assert_eq!(
            cursor.next(recorded),
            Ok(ReplayOutcome::Replayed { index: 0 })
        );
        assert!(cursor.is_live());
        assert_eq!(
            cursor.next(live.clone()),
            Ok(ReplayOutcome::Recorded { index: 1 })
        );
        assert_eq!(cursor.entries().last(), Some(&live));
        assert_eq!(cursor.recorded_len(), 1);
    }

    #[test]
    fn idempotency_deduplicates_and_expires_cached_results() {
        let now = Instant::now();
        let ttl = Duration::from_secs(60);
        let mut ledger = IdempotencyLedger::new(ttl);
        let result = TerminalResult::Success(b"done".to_vec());

        assert_eq!(ledger.start("invoke", now), IdempotencyDecision::Execute);
        assert_eq!(ledger.start("invoke", now), IdempotencyDecision::Duplicate);
        ledger.complete("invoke", result.clone(), now);
        assert_eq!(
            ledger.start("invoke", now),
            IdempotencyDecision::Completed(result)
        );
        assert_eq!(
            ledger.start("invoke", now + ttl),
            IdempotencyDecision::Execute
        );

        assert_eq!(ledger.start("pending", now), IdempotencyDecision::Execute);
        assert_eq!(
            ledger.start("pending", now + ttl),
            IdempotencyDecision::Execute
        );
    }
}
