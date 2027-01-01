use super::*;
use std::time::Duration;

fn qid(partition: u32, service: &str, key: &str) -> VQueueId {
    VQueueId::generate(VQueueKey {
        partition_key: partition,
        scope: None,
        limit_key: &LimitKey::None,
        exclusive: true,
        service_name: service,
        key: Some(key),
    })
}

fn entry(id: VQueueId, seq: u64, eid: u64) -> VQueueEntry {
    VQueueEntry::new(
        EntryKey::new(id, Seq(seq), EntryId(eid)),
        EntryTarget::keyed("svc", "handler", "key-1"),
    )
}

fn now(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

#[test]
fn vqueue_id_generate_is_deterministic_and_partition_scoped() {
    let a = qid(1, "svc", "key-1");
    let b = qid(1, "svc", "key-1");
    let other_partition = qid(2, "svc", "key-1");
    assert_eq!(a, b);
    assert_ne!(a, other_partition);
    assert_eq!(a.partition_key(), 1);
}

#[test]
fn vqueue_id_distinguishes_exclusive_from_shared() {
    let exclusive = VQueueId::generate(VQueueKey {
        partition_key: 1,
        scope: None,
        limit_key: &LimitKey::None,
        exclusive: true,
        service_name: "svc",
        key: Some("key-1"),
    });
    let shared = VQueueId::generate(VQueueKey {
        partition_key: 1,
        scope: None,
        limit_key: &LimitKey::None,
        exclusive: false,
        service_name: "svc",
        key: Some("key-1"),
    });
    assert_ne!(exclusive, shared);
}

#[test]
fn vqueue_id_distinguishes_key_and_service() {
    let a = qid(1, "svc", "key-1");
    let b = qid(1, "svc", "key-2");
    let c = qid(1, "other", "key-1");
    assert_ne!(a, b);
    assert_ne!(a, c);
}

#[test]
fn entry_key_orders_by_vqueue_then_seq_then_id() {
    let id_a = qid(1, "svc", "a");
    let id_b = qid(1, "svc", "b");
    let k1 = EntryKey::new(id_a.clone(), Seq(0), EntryId(1));
    let k2 = EntryKey::new(id_a.clone(), Seq(1), EntryId(1));
    let k3 = EntryKey::new(id_b.clone(), Seq(0), EntryId(1));
    assert!(k1 < k2);
    assert!(k2 < k3);
}

#[test]
fn enqueue_then_pop_next_returns_head_in_order() {
    let mut q = VQueue::new(qid(1, "svc", "key-1"));
    q.enqueue(entry(q.id().clone(), 0, 1)).unwrap();
    q.enqueue(entry(q.id().clone(), 1, 2)).unwrap();
    let first = q.next_decision(now(0));
    let second = q.next_decision(now(0));
    match (first, second) {
        (VQueueDecision::Run(e1), VQueueDecision::Run(e2)) => {
            assert_eq!(e1.key.seq, Seq(0));
            assert_eq!(e2.key.seq, Seq(1));
            assert_eq!(e1.stage, EntryStage::RunQueue);
            assert_eq!(e1.status, EntryStatus::Running);
        }
        other => panic!("expected two Run decisions, got {other:?}"),
    }
}

#[test]
fn pop_next_respects_run_at_eligibility() {
    let mut q = VQueue::new(qid(1, "svc", "key-1"));
    let key = q.id().clone();
    q.enqueue(VQueueEntry::scheduled(
        EntryKey::new(key.clone(), Seq(0), EntryId(1)),
        EntryTarget::new("svc", "h"),
        now(10),
    ))
    .unwrap();
    assert!(matches!(q.next_decision(now(5)), VQueueDecision::Empty));
    assert!(matches!(q.next_decision(now(10)), VQueueDecision::Run(_)));
}

#[test]
fn drr_quantum_limits_batch_to_quantum() {
    let mut q = VQueue::with_config(
        qid(1, "svc", "key-1"),
        VQueueConfig {
            quantum: 2,
            max_inbox: 24,
            max_running: usize::MAX,
        },
    );
    for seq in 0..3 {
        q.enqueue(entry(q.id().clone(), seq, seq + 1)).unwrap();
    }
    assert!(matches!(q.next_decision(now(0)), VQueueDecision::Run(_)));
    assert!(matches!(q.next_decision(now(0)), VQueueDecision::Run(_)));
    assert!(matches!(q.next_decision(now(0)), VQueueDecision::Run(_)));
    assert_eq!(q.num_running(), 3);
}

#[test]
fn complete_moves_running_to_done_and_frees_slot() {
    let mut q = VQueue::new(qid(1, "svc", "key-1"));
    let key = q.enqueue(entry(q.id().clone(), 0, 1)).unwrap();
    assert!(matches!(q.next_decision(now(0)), VQueueDecision::Run(_)));
    let done = q.complete(&key).unwrap();
    assert_eq!(done.status, EntryStatus::Done);
    assert!(q.is_dormant());
}

#[test]
fn yield_requeues_entry_as_waiting_with_new_run_at() {
    let mut q = VQueue::new(qid(1, "svc", "key-1"));
    let key = q.enqueue(entry(q.id().clone(), 0, 1)).unwrap();
    assert!(matches!(q.next_decision(now(0)), VQueueDecision::Run(_)));
    let yielded = q.yield_entry(&key, Some(now(5))).unwrap();
    assert_eq!(yielded.stage, EntryStage::Inbox);
    assert_eq!(yielded.status, EntryStatus::Waiting);
    assert_eq!(yielded.run_at, Some(now(5)));
    assert!(matches!(q.next_decision(now(4)), VQueueDecision::Empty));
    assert!(matches!(q.next_decision(now(5)), VQueueDecision::Run(_)));
}

#[test]
fn duplicate_enqueue_is_rejected() {
    let mut q = VQueue::new(qid(1, "svc", "key-1"));
    let key = EntryKey::new(q.id().clone(), Seq(0), EntryId(1));
    q.enqueue(entry(q.id().clone(), 0, 1)).unwrap();
    let dup = q.enqueue(entry(q.id().clone(), 0, 1)).unwrap_err();
    assert!(matches!(dup, VQueueError::DuplicateEntry(k) if k == key));
}

#[test]
fn inbox_capacity_enforced() {
    let mut q = VQueue::with_config(
        qid(1, "svc", "key-1"),
        VQueueConfig {
            quantum: 1,
            max_inbox: 2,
            max_running: usize::MAX,
        },
    );
    q.enqueue(entry(q.id().clone(), 0, 1)).unwrap();
    q.enqueue(entry(q.id().clone(), 1, 2)).unwrap();
    let full = q.enqueue(entry(q.id().clone(), 2, 3)).unwrap_err();
    assert!(matches!(full, VQueueError::InboxFull(_)));
}

#[test]
fn vqueue_set_round_robins_across_eligible_queues() {
    let mut set = VQueueSet::new();
    let a = qid(1, "svc", "a");
    let b = qid(1, "svc", "b");
    set.enqueue(entry(a.clone(), 0, 1)).unwrap();
    set.enqueue(entry(b.clone(), 0, 2)).unwrap();
    let first = set.next_decision(now(0));
    let second = set.next_decision(now(0));
    match (first, second) {
        (VQueueSetDecision::Run { queue: qa, .. }, VQueueSetDecision::Run { queue: qb, .. }) => {
            assert_ne!(qa, qb);
            assert!(qa == a || qa == b);
        }
        other => panic!("expected two Run decisions across queues, got {other:?}"),
    }
}

#[test]
fn vqueue_set_skips_ineligible_queue() {
    let mut set = VQueueSet::new();
    let a = qid(1, "svc", "a");
    let b = qid(1, "svc", "b");
    set.enqueue(VQueueEntry::scheduled(
        EntryKey::new(a.clone(), Seq(0), EntryId(1)),
        EntryTarget::new("svc", "h"),
        now(10),
    ))
    .unwrap();
    set.enqueue(entry(b.clone(), 0, 2)).unwrap();
    assert!(
        matches!(set.next_decision(now(0)), VQueueSetDecision::Run { queue, .. } if queue == b)
    );
}

#[test]
fn entry_serde_roundtrip() {
    let entry = entry(qid(1, "svc", "key-1"), 0, 1);
    let json = serde_json::to_string(&entry).unwrap();
    let back: VQueueEntry = serde_json::from_str(&json).unwrap();
    assert_eq!(entry, back);
}

#[test]
fn empty_queue_decision_is_empty() {
    let mut q = VQueue::new(qid(1, "svc", "key-1"));
    assert!(matches!(q.next_decision(now(0)), VQueueDecision::Empty));
    assert!(q.is_dormant());
}
