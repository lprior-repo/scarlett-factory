use std::collections::{HashSet, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use chrono::DateTime;
use serde_json::Value;

use super::factory_filter_options;
use super::factory_http_snapshot::{self, Snapshot};
use super::factory_js_fault::JsFault;
use super::factory_work_item_wire::{CardWireError, checked_card};

const MAX_PROJECTS: usize = 100;
const REFRESH_SHARDS: usize = 64;
const TTL: Duration = Duration::from_secs(60);
pub(super) const CLOCK_SKEW_MS: i64 = 5_000;

type Entry = ((String, String), Arc<Board>);

pub(super) struct Cache {
    entries: Mutex<VecDeque<Entry>>,
    hashes: RandomState,
    refresh: [tokio::sync::Mutex<()>; REFRESH_SHARDS],
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            entries: Mutex::default(),
            hashes: RandomState::new(),
            refresh: std::array::from_fn(|_| tokio::sync::Mutex::new(())),
        }
    }
}

impl Cache {
    pub(super) async fn lock(&self, scope: (&str, &str)) -> tokio::sync::MutexGuard<'_, ()> {
        let shard = self.hashes.hash_one(scope) as usize % REFRESH_SHARDS;
        self.refresh[shard].lock().await
    }

    pub(super) fn fresh(&self, scope: (&str, &str)) -> Option<Arc<Board>> {
        let entries = self.entries();
        let board = &entries.get(position(&entries, scope)?)?.1;
        (board.taken_at.elapsed() < TTL).then(|| Arc::clone(board))
    }

    pub(super) fn insert(&self, scope: (&str, &str), board: Arc<Board>) {
        let mut entries = self.entries();
        let dropped = if let Some(index) = position(&entries, scope) {
            entries.remove(index)
        } else if entries.len() == MAX_PROJECTS {
            entries.pop_front()
        } else {
            None
        };
        entries.push_back(((scope.0.to_owned(), scope.1.to_owned()), board));
        drop(entries);
        drop(dropped);
    }

    pub(super) fn remove(&self, scope: (&str, &str)) {
        let mut entries = self.entries();
        let dropped = position(&entries, scope).and_then(|index| entries.remove(index));
        drop(entries);
        drop(dropped);
    }

    fn entries(&self) -> MutexGuard<'_, VecDeque<Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn position(entries: &VecDeque<Entry>, scope: (&str, &str)) -> Option<usize> {
    entries
        .iter()
        .position(|((org, project), _)| (org.as_str(), project.as_str()) == scope)
}

pub(super) struct Board {
    pub(super) version: String,
    pub(super) cursor: i64,
    pub(super) cards: Vec<Arc<Card>>,
    taken_at: Instant,
    id: String,
    shows_review: bool,
    full: OnceLock<Arc<Snapshot>>,
    filter_options: OnceLock<Result<Arc<Snapshot>, JsFault>>,
    check: OnceLock<String>,
}

impl Board {
    pub(super) fn new(
        version: String,
        cursor: i64,
        id: String,
        cards: Vec<Arc<Card>>,
        previous: Option<&Self>,
    ) -> Self {
        Self {
            version,
            cursor,
            shows_review: cards.iter().any(|card| card.wire["board"] == "review"),
            cards,
            taken_at: previous.map_or_else(Instant::now, |board| board.taken_at),
            id,
            full: OnceLock::new(),
            check: OnceLock::new(),
            filter_options: OnceLock::new(),
        }
    }

    pub(super) fn shows_review(&self) -> bool {
        self.shows_review
    }

    pub(super) fn full(&self) -> Arc<Snapshot> {
        Arc::clone(self.full.get_or_init(|| {
            Arc::new(factory_http_snapshot::board(
                self.cards.iter().map(|card| &card.wire),
                &self.id,
                (!self.shows_review).then_some(self.cursor),
            ))
        }))
    }

    pub(super) fn filter_options(&self) -> Result<Arc<Snapshot>, JsFault> {
        self.filter_options
            .get_or_init(|| {
                factory_filter_options::snapshot(self.cards.iter().map(|card| &card.wire))
            })
            .clone()
    }

    pub(super) fn check(&self) -> &str {
        self.check.get_or_init(|| {
            let sum = self.cards.iter().fold(0u32, |sum, card| {
                let hash = card.id().encode_utf16().fold(2_166_136_261, hash_unit);
                let hash = hash_unit(hash, u16::from(b':'));
                let hash = card.changed_at.map_or(hash, |stamp| {
                    stamp.to_string().encode_utf16().fold(hash, hash_unit)
                });
                sum.wrapping_add(hash)
            });
            format!("{}.{sum}", self.cards.len())
        })
    }

    pub(super) fn merge(&self, mut changed: Vec<Arc<Card>>, removed: &[String]) -> Vec<Arc<Card>> {
        if changed.is_empty() && removed.is_empty() {
            return self.cards.clone();
        }
        let deleted: HashSet<_> = removed.iter().map(String::as_str).collect();
        changed.retain(|card| !deleted.contains(card.id()));
        let affected: HashSet<_> = changed
            .iter()
            .map(|card| card.id())
            .chain(deleted)
            .collect();
        let previous = self
            .cards
            .iter()
            .filter(|card| !affected.contains(card.id()));
        let mut merged = Vec::with_capacity(self.cards.len().max(changed.len()));
        merged.extend(previous.cloned());
        merged.append(&mut changed);
        merged.sort_unstable_by(|a, b| {
            b.created_at_micros
                .cmp(&a.created_at_micros)
                .then_with(|| b.id().cmp(a.id()))
        });
        merged
    }
}

fn hash_unit(hash: u32, unit: u16) -> u32 {
    (hash ^ u32::from(unit)).wrapping_mul(16_777_619)
}

pub(super) struct Card {
    pub(super) wire: Value,
    pub(super) changed_at: Option<i64>,
    created_at_micros: i64,
}

impl Card {
    pub(super) fn new(wire: Value, created_at_micros: Option<i64>) -> Result<Self, CardWireError> {
        checked_card(&wire)?;
        let wire_created_at =
            stamp(&wire, "createdAt")?.ok_or(CardWireError::Shape("createdAt"))?;
        Ok(Self {
            changed_at: stamp(&wire, "changedAt")?,
            created_at_micros: created_at_micros.unwrap_or_else(|| wire_created_at * 1_000),
            wire,
        })
    }

    pub(super) fn id(&self) -> &str {
        self.wire["id"].as_str().unwrap_or_default()
    }
}

fn stamp(card: &Value, key: &'static str) -> Result<Option<i64>, CardWireError> {
    card[key]
        .as_str()
        .map(|text| {
            DateTime::parse_from_rfc3339(text)
                .map(|time| time.timestamp_millis())
                .map_err(|_| CardWireError::Timestamp(key))
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshing_a_snapshot_does_not_extend_its_lifetime() {
        let cache = Cache::default();
        let scope = ("org", "board");
        let mut original = Board::new("v1".into(), 10, "first".into(), Vec::new(), None);
        original.taken_at -= TTL;
        let updated = Board::new(
            "v2".into(),
            20,
            "second".into(),
            Vec::new(),
            Some(&original),
        );
        cache.insert(scope, Arc::new(updated));
        assert!(
            cache.fresh(scope).is_none(),
            "a delta must expire at the full read's deadline"
        );
        cache.insert(
            scope,
            Arc::new(Board::new(
                "v2".into(),
                21,
                "third".into(),
                Vec::new(),
                None,
            )),
        );
        assert_eq!(cache.fresh(scope).map(|board| board.cursor), Some(21));
    }

    #[test]
    fn unrelated_board_delta_preserves_postgres_creation_order() -> Result<(), CardWireError> {
        fn card(id: &str, micros: i64) -> Result<Arc<Card>, CardWireError> {
            Card::new(
                serde_json::json!({
                    "id": id, "board": "work", "parentWorkItemId": null, "sessions": {},
                    "externalSource": null, "workItem": {"sources": []},
                    "createdAt": "2026-12-13T10:00:00.123Z"
                }),
                Some(micros),
            )
            .map(Arc::new)
        }
        let earlier = card("z", 1_797_156_000_123_001)?;
        let later = card("a", 1_797_156_000_123_999)?;
        let tied = card("b", 1_797_156_000_123_999)?;
        let previous = Board::new(
            "v1".into(),
            10,
            "board".into(),
            vec![Arc::clone(&tied), Arc::clone(&later), earlier],
            None,
        );
        let merged = previous.merge(vec![card("unrelated", 1_797_156_000_123_000)?], &[]);
        assert_eq!(
            merged.iter().map(|card| card.id()).collect::<Vec<_>>(),
            ["b", "a", "z", "unrelated"]
        );
        assert_eq!(merged[0].wire["createdAt"], merged[2].wire["createdAt"]);
        Ok(())
    }

    #[test]
    fn eviction_counts_org_and_project_and_keeps_the_refreshed_entry() {
        let cache = Cache::default();
        let board = Arc::new(Board::new(
            "v1".into(),
            10,
            "first".into(),
            Vec::new(),
            None,
        ));
        for tenant in 0..MAX_PROJECTS {
            cache.insert((&tenant.to_string(), "same-project"), Arc::clone(&board));
        }
        cache.insert(("0", "same-project"), Arc::clone(&board));
        cache.insert(("outlier", "same-project"), Arc::clone(&board));
        assert!(cache.fresh(("1", "same-project")).is_none());
        assert!(cache.fresh(("0", "same-project")).is_some());
        assert!(cache.fresh(("outlier", "same-project")).is_some());
    }
}
