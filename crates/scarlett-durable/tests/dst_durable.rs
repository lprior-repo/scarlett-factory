use scarlett_durable::journal_replay::{
    IdempotencyDecision, IdempotencyLedger, JournalCursor, JournalEntry, ReplayMismatch,
    ReplayOutcome, TerminalResult,
};
use scarlett_durable::pg_durable::{
    Activity, ExecutionId, HistoryEvent, HistoryEventLog, OrchestrationInstance, PgDurableError,
    Timer, WorkItemBatch, WorkItemQueue,
};
use scarlett_durable::timer_queue::TimerQueue;
use scarlett_durable::vqueues::{
    EntryId, EntryKey, EntryStage, EntryStatus, EntryTarget, LimitKey, Seq, VQueueEntry, VQueueId,
    VQueueKey, VQueueSet, VQueueSetDecision,
};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant, SystemTime};
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9e37_79b9_7f4a_7c15)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, upper: usize) -> usize {
        let upper = match u64::try_from(upper) {
            Ok(upper) => upper,
            Err(_) => panic!("usize must fit in u64"),
        };
        match usize::try_from(self.next() % upper) {
            Ok(value) => value,
            Err(_) => panic!("random value must fit in usize"),
        }
    }
    fn shuffle<T>(&mut self, values: &mut [T]) {
        for index in (1..values.len()).rev() {
            let other = self.below(index + 1);
            values.swap(index, other);
        }
    }
}
fn journal_entry(rng: &mut Rng, index: usize) -> JournalEntry {
    let kind = rng.below(3);
    let payload: Vec<u8> = (0..rng.below(16))
        .map(|_| u8::try_from(rng.next() & 0xff).unwrap_or(0))
        .collect();
    JournalEntry::new(format!("type-{kind}"), format!("name-{index}"), payload)
}
fn queue_id(partition: u32) -> VQueueId {
    VQueueId::generate(VQueueKey {
        partition_key: partition,
        scope: None,
        limit_key: &LimitKey::None,
        exclusive: true,
        service_name: "service",
        key: Some("key"),
    })
}
fn queue_entry(id: &VQueueId, seq: u64, entry_id: u64) -> VQueueEntry {
    VQueueEntry::new(
        EntryKey::new(id.clone(), Seq(seq), EntryId(entry_id)),
        EntryTarget::new("service", "handler"),
    )
}
#[test]
fn pg_durable_randomized_concurrent_locks_and_stale_fencing() {
    for seed in 0..3 {
        let mut queue = WorkItemQueue::new();
        queue
            .enqueue_orchestration(OrchestrationInstance::new(
                "flow",
                vec![u8::try_from(seed).unwrap()],
            ))
            .unwrap();
        let queue = Arc::new(Mutex::new(queue));
        let barrier = Arc::new(Barrier::new(4));
        let successes = Arc::new(Mutex::new(0usize));
        std::thread::scope(|scope| {
            for worker in 0..4u64 {
                let queue = Arc::clone(&queue);
                let barrier = Arc::clone(&barrier);
                let successes = Arc::clone(&successes);
                scope.spawn(move || {
                    let mut rng = Rng::new(seed * 100 + worker);
                    barrier.wait();
                    for _ in 0..4 + rng.below(5) {
                        let acquired = queue.lock().unwrap().acquire_work_item("flow");
                        match acquired {
                            Ok(token) => {
                                let mut guard = queue.lock().unwrap();
                                let renewed = guard.renew_lock("flow", token).unwrap();
                                assert!(matches!(
                                    guard.complete_work_item("flow", token, WorkItemBatch::new()),
                                    Err(PgDurableError::StaleLock { .. })
                                ));
                                guard
                                    .complete_work_item("flow", renewed, WorkItemBatch::new())
                                    .unwrap();
                                *successes.lock().unwrap() += 1;
                            }
                            Err(PgDurableError::WorkItemAlreadyLocked) => {}
                            Err(other) => panic!("unexpected acquisition error: {other:?}"),
                        }
                        if rng.below(2) == 0 {
                            std::thread::yield_now();
                        }
                    }
                });
            }
        });
        assert!(*successes.lock().unwrap() > 0);
        assert_eq!(queue.lock().unwrap().lease("flow"), None);
    }
}
#[test]
fn pg_durable_continue_as_new_chain_and_deterministic_history_replay() {
    let mut rng = Rng::new(11);
    let mut instance =
        OrchestrationInstance::with_execution("eternal", ExecutionId::new(3), vec![1]);
    for step in 0..16u64 {
        let input = vec![
            u8::try_from(step).unwrap(),
            u8::try_from(rng.next() & 0xff).unwrap(),
        ];
        let event = instance.continue_as_new(input.clone());
        assert_eq!(instance.instance_id, "eternal");
        assert_eq!(instance.execution_id, ExecutionId::new(step + 4));
        assert_eq!(instance.input, input);
        assert_eq!(instance.history.len(), 1);
        assert!(
            matches!(event, HistoryEvent::ContinuedAsNew { new_execution_id, .. } if new_execution_id == instance.execution_id)
        );
    }
    let log = HistoryEventLog::from_events(vec![
        HistoryEvent::TaskScheduled {
            task_id: 1,
            name: "a".into(),
            input: vec![1],
        },
        HistoryEvent::TaskCompleted {
            task_id: 1,
            result: vec![2],
        },
        HistoryEvent::TimerCreated {
            timer_id: 2,
            fire_at: 9,
        },
        HistoryEvent::TimerFired { timer_id: 2 },
    ]);
    let mut first = instance.replay();
    let mut second = first.clone();
    for expected in log.events() {
        assert_eq!(first.next(&log), Some(expected));
        assert_eq!(second.next(&log), Some(expected));
    }
    assert_eq!(first.next(&log), None);
    assert_eq!(second.next(&log), None);
    first.reset();
    assert_eq!(first.position(), 0);
}
#[test]
fn pg_durable_batch_commit_and_rollback() {
    let mut queue = WorkItemQueue::new();
    queue
        .enqueue_orchestration(OrchestrationInstance::new("parent", vec![1]))
        .unwrap();
    queue
        .enqueue_activity(Activity::new(1, "existing", vec![1]))
        .unwrap();
    queue.enqueue_timer(Timer::new(1, 10)).unwrap();
    let token = queue.acquire_work_item("parent").unwrap();
    let batch = WorkItemBatch::new()
        .with_history_events(vec![HistoryEvent::TaskScheduled {
            task_id: 1,
            name: "work".into(),
            input: vec![1],
        }])
        .with_activities(vec![Activity::new(2, "new", vec![2])])
        .with_timers(vec![Timer::new(2, 20)])
        .with_sub_orchestrations(vec![OrchestrationInstance::new("child", vec![3])]);
    queue.complete_work_item("parent", token, batch).unwrap();
    assert!(queue.activity_queue().get(2).is_some());
    assert!(queue.timers().contains_key(&2));
    assert!(queue.orchestration_queue().contains("child"));
    assert_eq!(queue.lease("parent"), None);
    let token = queue.acquire_work_item("parent").unwrap();
    let before = (
        queue.activity_queue().clone(),
        queue.timers().clone(),
        queue.instance("parent").unwrap().history.len(),
    );
    let result = queue.complete_work_item(
        "parent",
        token,
        WorkItemBatch::new()
            .with_history_events(vec![HistoryEvent::TaskScheduled {
                task_id: 2,
                name: "bad".into(),
                input: vec![],
            }])
            .with_activities(vec![
                Activity::new(3, "new", vec![3]),
                Activity::new(1, "duplicate", vec![]),
            ])
            .with_timers(vec![Timer::new(3, 30)]),
    );
    assert!(matches!(
        result,
        Err(PgDurableError::ActivityAlreadyQueued(1))
    ));
    assert_eq!(queue.activity_queue(), &before.0);
    assert_eq!(queue.timers(), &before.1);
    assert_eq!(queue.instance("parent").unwrap().history.len(), before.2);
    assert_eq!(queue.lease("parent"), Some(token));
    queue.abandon_work_item("parent", token).unwrap();
}
#[allow(clippy::disallowed_methods)]
#[test]
fn journal_replay_randomized_exact_mismatch_and_ledger() {
    for seed in 0..3 {
        let mut rng = Rng::new(seed + 40);
        let recorded = (0..24)
            .map(|index| journal_entry(&mut rng, index))
            .collect::<Vec<_>>();
        let mut cursor = JournalCursor::new(recorded.clone());
        for (index, entry) in recorded.iter().cloned().enumerate() {
            assert_eq!(cursor.next(entry), Ok(ReplayOutcome::Replayed { index }));
        }
        let live = (24..32)
            .map(|index| journal_entry(&mut rng, index))
            .collect::<Vec<_>>();
        for (offset, entry) in live.iter().cloned().enumerate() {
            assert_eq!(
                cursor.next(entry),
                Ok(ReplayOutcome::Recorded { index: 24 + offset })
            );
        }
        let mut expected = recorded.clone();
        expected.extend(live);
        assert_eq!(cursor.entries(), expected.as_slice());
        for kind in 0..3 {
            let mut bad = recorded[5].clone();
            match kind {
                0 => bad.entry_type = "changed".into(),
                1 => bad.name = "changed".into(),
                _ => bad.payload.push(255),
            }
            let mut cursor = JournalCursor::new(recorded.clone());
            for entry in recorded.iter().take(5).cloned() {
                cursor.next(entry).unwrap();
            }
            let result = cursor.next(bad);
            match kind {
                0 => assert!(matches!(
                    result,
                    Err(ReplayMismatch::EntryType { index: 5, .. })
                )),
                1 => assert!(matches!(result, Err(ReplayMismatch::Name { index: 5, .. }))),
                _ => assert!(matches!(
                    result,
                    Err(ReplayMismatch::PayloadHash { index: 5, .. })
                )),
            }
            assert_eq!(cursor.position(), 5);
        }
    }
    let start = Instant::now();
    let mut ledger = IdempotencyLedger::new(Duration::from_secs(1));
    assert_eq!(ledger.start("key", start), IdempotencyDecision::Execute);
    assert_eq!(ledger.start("key", start), IdempotencyDecision::Duplicate);
    ledger.complete("key", TerminalResult::Success(vec![7]), start);
    assert_eq!(
        ledger.start("key", start),
        IdempotencyDecision::Completed(TerminalResult::Success(vec![7]))
    );
    ledger.expire(start + Duration::from_secs(2));
    assert_eq!(
        ledger.start("key", start + Duration::from_secs(2)),
        IdempotencyDecision::Execute
    );
}
struct ReadyWake;
impl std::task::Wake for ReadyWake {
    fn wake(self: Arc<Self>) {}
}
fn run_ready<F: std::future::Future>(future: F) -> F::Output {
    let waker = std::task::Waker::from(Arc::new(ReadyWake));
    let mut context = std::task::Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    match std::future::Future::poll(future.as_mut(), &mut context) {
        std::task::Poll::Ready(output) => output,
        std::task::Poll::Pending => panic!("due timer unexpectedly pending"),
    }
}
#[test]
fn timer_queue_randomized_out_of_order_firing_is_monotonic() {
    for seed in 0..3 {
        let mut rng = Rng::new(seed + 80);
        let mut order = (0..24u64).collect::<Vec<_>>();
        rng.shuffle(&mut order);
        let base = SystemTime::UNIX_EPOCH;
        let now = base + Duration::from_secs(1);
        let mut queue = TimerQueue::new();
        for offset in order {
            queue.sleep_until(base + Duration::from_millis(offset), offset + 100);
        }
        let mut previous = SystemTime::UNIX_EPOCH;
        for offset in 0..24u64 {
            let entry = run_ready(queue.await_timer_with_now(|| now)).expect("timer was inserted");
            let at = entry.sleep_until();
            assert_eq!(at, base + Duration::from_millis(offset));
            assert!(previous <= at);
            assert_eq!(entry.into_inner(), offset + 100);
            previous = at;
        }
        assert!(queue.is_empty());
    }
}
#[test]
fn vqueues_randomized_fifo_and_partition_isolation() {
    let mut rng = Rng::new(120);
    let mut partitions = (0..4u32).collect::<Vec<_>>();
    rng.shuffle(&mut partitions);
    let mut set = VQueueSet::new();
    let mut waiting = BTreeMap::<VQueueId, VecDeque<EntryKey>>::new();
    let mut next_id = 0;
    for partition in partitions {
        let id = queue_id(partition);
        for seq in 0..5u64 {
            let entry = queue_entry(&id, seq, next_id);
            next_id += 1;
            let key = entry.key.clone();
            set.enqueue(entry).unwrap();
            waiting.entry(id.clone()).or_default().push_back(key);
        }
    }
    let mut seen = BTreeMap::<VQueueId, usize>::new();
    let mut completed = 0;
    loop {
        match set.next_decision(Duration::ZERO) {
            VQueueSetDecision::Run { queue, entry } => {
                assert_eq!(queue, entry.key.vqueue_id);
                let expected = waiting.get(&queue).unwrap().front().cloned().unwrap();
                assert_eq!(entry.key, expected);
                waiting.get_mut(&queue).unwrap().pop_front();
                assert_eq!(entry.stage, EntryStage::RunQueue);
                assert_eq!(entry.status, EntryStatus::Running);
                assert_eq!(set.complete(&entry.key).unwrap().status, EntryStatus::Done);
                *seen.entry(queue).or_default() += 1;
                completed += 1;
            }
            VQueueSetDecision::Empty => break,
            VQueueSetDecision::Yield { .. } => panic!("unexpected yield"),
        }
    }
    assert_eq!(completed, 20);
    assert_eq!(seen.len(), 4);
    for (id, keys) in waiting {
        assert!(keys.is_empty());
        assert_eq!(seen.get(&id), Some(&5));
    }
}
