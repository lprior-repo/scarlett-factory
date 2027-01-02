use chrono::Utc;
use scarlett_runtime::api_runs::ItemBody;

use super::*;

fn subscription(
    granted: Vec<Uuid>,
    project: Option<Uuid>,
    runs: Option<HashSet<Uuid>>,
    positions: HashMap<Uuid, u64>,
    capacity: usize,
) -> (
    Subscription,
    mpsc::Receiver<Arc<StreamItem>>,
    oneshot::Receiver<Close>,
) {
    let (sender, receiver) = mpsc::channel(capacity);
    let (closed, close_receiver) = oneshot::channel();
    (
        Subscription {
            grants: Grants {
                access: Access::Local,
                user: "test".into(),
                projects: granted.clone(),
            },
            filter: Filter {
                granted,
                project,
                runs,
            },
            positions,
            completed: HashSet::new(),
            sender,
            closed,
        },
        receiver,
        close_receiver,
    )
}

fn state_with(id: u64, subscription: Subscription) -> HubState {
    HubState {
        next_subscriber: id,
        subscribers: HashMap::from([(id, subscription)]),
        ..HubState::new()
    }
}

fn item(run: Uuid, seq: u64) -> StreamItem {
    StreamItem {
        run,
        seq,
        recorded_at: Utc::now(),
        body: ItemBody::Record {
            execution: 0,
            seq,
            origin: "test".into(),
            body: serde_json::json!({"seq": seq}),
        },
    }
}

fn hub(grace: Duration) -> Arc<Hub> {
    hub_named("test", grace)
}

fn hub_named(org: &str, grace: Duration) -> Arc<Hub> {
    Arc::new(Hub {
        pool: sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/scarlett")
            .expect("lazy pool"),
        org: org.to_owned(),
        state: AsyncMutex::new(HubState::new()),
        empty_grace: grace,
    })
}

fn reader_hub(reader: Option<u64>, generation: u64) -> Arc<Hub> {
    Arc::new(Hub {
        pool: sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/scarlett")
            .expect("lazy pool"),
        org: "test".to_owned(),
        state: AsyncMutex::new(HubState {
            reader,
            generation,
            ..HubState::new()
        }),
        empty_grace: Duration::from_secs(3_600),
    })
}

fn publish(state: &mut HubState, project: Uuid, items: Vec<StreamItem>) {
    publish_page(state, project, items, 0, false);
}

#[test]
fn filter_limits_projects_and_runs() {
    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    let run = Uuid::new_v4();
    let other_run = Uuid::new_v4();
    let filter = Filter {
        granted: vec![project, other_project],
        project: Some(project),
        runs: Some(HashSet::from([run])),
    };
    assert_eq!(filter.projects(), vec![project]);
    assert!(filter.allows(project, run));
    assert!(!filter.allows(project, other_run));
    assert!(!filter.allows(other_project, run));
    let foreign = Filter {
        granted: vec![other_project],
        project: Some(project),
        runs: None,
    };
    assert!(foreign.projects().is_empty());
    assert!(!foreign.allows(project, run));
}

#[test]
fn run_created_after_subscribing_is_replayed_from_the_first_event() {
    let project = Uuid::new_v4();
    let run = Uuid::new_v4();
    let (subscriber, mut receiver, _closed) =
        subscription(vec![project], None, None, HashMap::new(), 8);
    let mut state = state_with(1, subscriber);
    assert_eq!(prepare_run(&mut state, project, run, 5, false), Some(0));
    publish(
        &mut state,
        project,
        vec![
            item(run, 1),
            item(run, 2),
            item(run, 3),
            item(run, 4),
            item(run, 5),
        ],
    );
    let seqs = (0..5)
        .map(|_| receiver.try_recv().expect("replayed event").seq)
        .collect::<Vec<_>>();
    assert_eq!(seqs, vec![1, 2, 3, 4, 5]);
    assert_eq!(state.subscribers[&1].positions[&run], 5);
}

#[test]
fn subscriber_seeded_at_the_head_only_receives_new_events() {
    let project = Uuid::new_v4();
    let run = Uuid::new_v4();
    let (subscriber, mut receiver, _closed) =
        subscription(vec![project], None, None, HashMap::from([(run, 2)]), 8);
    let mut state = state_with(1, subscriber);
    assert_eq!(prepare_run(&mut state, project, run, 5, false), Some(2));
    publish(
        &mut state,
        project,
        vec![item(run, 3), item(run, 4), item(run, 5)],
    );
    let seqs = (0..3)
        .map(|_| receiver.try_recv().expect("live event").seq)
        .collect::<Vec<_>>();
    assert_eq!(seqs, vec![3, 4, 5]);
}

#[test]
fn prepare_run_does_not_cross_project_or_run_filters() {
    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    let run = Uuid::new_v4();
    let other_run = Uuid::new_v4();
    let (subscriber, _rx, _closed) = subscription(
        vec![project],
        None,
        Some(HashSet::from([run])),
        HashMap::new(),
        1,
    );
    let mut state = state_with(1, subscriber);
    assert_eq!(prepare_run(&mut state, other_project, run, 9, false), None);
    assert_eq!(prepare_run(&mut state, project, other_run, 9, false), None);
    assert!(state.subscribers[&1].positions.is_empty());
}

#[test]
fn seed_cursors_tracks_running_positions_and_completed_terminal_runs() {
    let early = Uuid::from_u128(1_000);
    let late = Uuid::from_u128(2_000);
    let running = Uuid::from_u128(3_000);
    let heads = vec![(early, 4, true), (late, 9, true), (running, 12, false)];
    let (positions, completed) = seed_cursors(heads);
    assert_eq!(positions, HashMap::from([(running, 12)]));
    assert_eq!(completed, HashSet::from([early, late]));
}

#[test]
fn consumed_terminal_run_is_pruned_and_never_replayed() {
    let project = Uuid::new_v4();
    let run = Uuid::from_u128(7_000);
    let (subscriber, mut receiver, _closed) =
        subscription(vec![project], None, None, HashMap::from([(run, 5)]), 8);
    let mut state = state_with(1, subscriber);
    assert_eq!(prepare_run(&mut state, project, run, 5, true), None);
    assert!(state.subscribers[&1].positions.is_empty());
    assert!(state.subscribers[&1].completed.contains(&run));
    assert_eq!(prepare_run(&mut state, project, run, 5, true), None);
    publish(&mut state, project, vec![item(run, 4), item(run, 5)]);
    assert!(receiver.try_recv().is_err());
    assert!(state.subscribers[&1].positions.is_empty());
}

#[test]
fn terminal_run_consumed_by_publish_is_pruned_and_never_replayed() {
    let project = Uuid::new_v4();
    let run = Uuid::from_u128(8_000);
    let (subscriber, mut receiver, _closed) =
        subscription(vec![project], None, None, HashMap::new(), 8);
    let mut state = state_with(1, subscriber);
    assert_eq!(prepare_run(&mut state, project, run, 3, true), Some(0));
    publish_page(
        &mut state,
        project,
        vec![item(run, 1), item(run, 2), item(run, 3)],
        3,
        true,
    );
    assert_eq!(receiver.try_recv().expect("replayed event").seq, 1);
    assert_eq!(receiver.try_recv().expect("replayed event").seq, 2);
    assert_eq!(receiver.try_recv().expect("replayed event").seq, 3);
    assert!(state.subscribers[&1].positions.is_empty());
    assert!(state.subscribers[&1].completed.contains(&run));
    assert_eq!(prepare_run(&mut state, project, run, 3, true), None);
    publish_page(&mut state, project, vec![item(run, 3)], 3, true);
    assert!(receiver.try_recv().is_err());
}

#[test]
fn terminal_run_present_at_subscription_is_not_replayed() {
    let project = Uuid::new_v4();
    let covered = Uuid::from_u128(2_000);
    let (mut subscriber, mut receiver, _closed) =
        subscription(vec![project], None, None, HashMap::new(), 8);
    subscriber.completed.insert(covered);
    let mut state = state_with(1, subscriber);
    assert_eq!(prepare_run(&mut state, project, covered, 3, true), None);
    publish(&mut state, project, vec![item(covered, 3)]);
    assert!(receiver.try_recv().is_err());
    assert!(state.subscribers[&1].positions.is_empty());
}

#[test]
fn late_terminal_run_with_an_older_uuid_replays_from_the_first_event() {
    let project = Uuid::new_v4();
    let covered = Uuid::from_u128(9_000);
    let older = Uuid::from_u128(1_000);
    let (mut subscriber, mut receiver, _closed) =
        subscription(vec![project], None, None, HashMap::new(), 8);
    subscriber.completed.insert(covered);
    let mut state = state_with(1, subscriber);
    assert_eq!(prepare_run(&mut state, project, older, 2, true), Some(0));
    publish(&mut state, project, vec![item(older, 1), item(older, 2)]);
    assert_eq!(receiver.try_recv().expect("replayed event").seq, 1);
    assert_eq!(receiver.try_recv().expect("replayed event").seq, 2);
    assert_eq!(state.subscribers[&1].positions[&older], 2);
}

#[test]
fn running_run_at_the_head_keeps_its_cursor_for_future_events() {
    let project = Uuid::new_v4();
    let run = Uuid::from_u128(5_000);
    let (subscriber, mut receiver, _closed) =
        subscription(vec![project], None, None, HashMap::from([(run, 4)]), 8);
    let mut state = state_with(1, subscriber);
    assert_eq!(prepare_run(&mut state, project, run, 4, false), None);
    assert_eq!(state.subscribers[&1].positions[&run], 4);
    publish(&mut state, project, vec![item(run, 5)]);
    assert_eq!(receiver.try_recv().expect("live event").seq, 5);
    assert_eq!(state.subscribers[&1].positions[&run], 5);
}

#[test]
fn publish_never_creates_positions_for_unscanned_runs() {
    let project = Uuid::new_v4();
    let run = Uuid::new_v4();
    let (subscriber, mut receiver, _closed) =
        subscription(vec![project], None, None, HashMap::new(), 8);
    let mut state = state_with(1, subscriber);
    publish(&mut state, project, vec![item(run, 1)]);
    assert!(receiver.try_recv().is_err());
    assert!(state.subscribers[&1].positions.is_empty());
}

#[tokio::test]
async fn slow_subscriber_is_removed_with_resume_cursor() {
    let project = Uuid::new_v4();
    let run = Uuid::new_v4();
    let (subscriber, mut receiver, closed) =
        subscription(vec![project], None, None, HashMap::new(), 1);
    let mut state = state_with(1, subscriber);
    prepare_run(&mut state, project, run, 2, false);
    publish(&mut state, project, vec![item(run, 1)]);
    publish(&mut state, project, vec![item(run, 2)]);
    assert!(state.subscribers.is_empty());
    assert!(matches!(closed.await, Ok(Close::Slow)));
    assert_eq!(receiver.try_recv().expect("buffered event").seq, 1);
    assert!(receiver.try_recv().is_err());
    let body = error_bytes(Close::Slow, &HashMap::from([(run, 1)]));
    let body = String::from_utf8(body.to_vec()).expect("UTF-8 error frame");
    assert!(body.contains(&api_runs::uuid_to_ulid(run).to_string()));
    assert!(body.contains(":1"));
    assert!(body.contains("\"retryable\":true"));
}

#[tokio::test]
async fn slow_subscriber_receives_nothing_after_the_dropped_event() {
    let project = Uuid::new_v4();
    let run = Uuid::new_v4();
    let (subscriber, mut receiver, closed) =
        subscription(vec![project], None, None, HashMap::new(), 1);
    let mut state = state_with(1, subscriber);
    prepare_run(&mut state, project, run, 4, false);
    publish(
        &mut state,
        project,
        vec![item(run, 1), item(run, 2), item(run, 3), item(run, 4)],
    );
    assert!(matches!(closed.await, Ok(Close::Slow)));
    let seqs = std::iter::from_fn(|| receiver.try_recv().ok())
        .map(|item| item.seq)
        .collect::<Vec<_>>();
    assert_eq!(seqs, vec![1]);
    let resume = HashMap::from([(run, 1)]);
    let body =
        String::from_utf8(error_bytes(Close::Slow, &resume).to_vec()).expect("UTF-8 error frame");
    assert!(body.contains("\"retryable\":true"));
}

#[tokio::test]
async fn reader_survives_active_subscribers_and_drains_after_the_grace() {
    let project = Uuid::new_v4();
    let hub = hub(Duration::ZERO);
    let (subscriber, _rx, _closed) = subscription(vec![project], None, None, HashMap::new(), 8);
    hub.state.lock().await.subscribers.insert(1, subscriber);
    hub.state.lock().await.reader = Some(1);
    hub.state.lock().await.generation = 1;
    assert!(matches!(hub.reader_state(1).await, Reader::Active));
    assert_eq!(hub.state.lock().await.reader, Some(1));
    hub.state.lock().await.subscribers.clear();
    assert!(matches!(hub.reader_state(1).await, Reader::Drained));
    assert_eq!(hub.state.lock().await.reader, Some(1));
    assert!(!hub.drain(1).await);
    assert_eq!(hub.state.lock().await.reader, None);
    assert_eq!(hub.state.lock().await.empty_since, None);
    assert!(matches!(hub.reader_state(1).await, Reader::Stale));
}

#[tokio::test]
async fn empty_reader_waits_for_the_configured_grace() {
    let hub = reader_hub(Some(1), 1);
    assert!(matches!(hub.reader_state(1).await, Reader::Active));
    assert!(matches!(hub.reader_state(1).await, Reader::Active));
    assert_eq!(hub.state.lock().await.reader, Some(1));
}

#[tokio::test]
async fn drain_rechecks_generation_and_subscribers_before_evicting() {
    let project = Uuid::new_v4();
    let hub = hub(Duration::ZERO);
    {
        let mut state = hub.state.lock().await;
        state.reader = Some(1);
        state.generation = 1;
        state.scan_after = Some(Uuid::new_v4());
    }
    assert!(matches!(hub.reader_state(1).await, Reader::Drained));
    assert!(!hub.drain(2).await);
    assert_eq!(hub.state.lock().await.reader, Some(1));
    {
        let (subscriber, _rx, _closed) = subscription(vec![project], None, None, HashMap::new(), 8);
        hub.state.lock().await.subscribers.insert(2, subscriber);
    }
    assert!(hub.drain(1).await);
    assert_eq!(hub.state.lock().await.reader, Some(1));
    assert!(hub.state.lock().await.scan_after.is_some());
    hub.state.lock().await.subscribers.clear();
    assert!(!hub.drain(1).await);
    assert_eq!(hub.state.lock().await.reader, None);
    assert!(hub.state.lock().await.scan_after.is_none());
    hub.ensure_reader().await;
    assert_eq!(hub.state.lock().await.reader, Some(2));
}

#[tokio::test]
async fn ensure_reader_supersedes_a_finished_reader_and_ignores_live_ones() {
    let hub = hub(Duration::from_secs(3_600));
    hub.ensure_reader().await;
    let first = hub.state.lock().await.reader;
    assert_eq!(first, Some(1));
    hub.ensure_reader().await;
    assert_eq!(hub.state.lock().await.reader, first);
    assert!(matches!(hub.reader_state(2).await, Reader::Stale));
    {
        let mut state = hub.state.lock().await;
        state.reader = None;
    }
    hub.ensure_reader().await;
    assert_eq!(hub.state.lock().await.reader, Some(2));
    assert!(matches!(hub.reader_state(1).await, Reader::Stale));
    assert!(matches!(hub.reader_state(2).await, Reader::Active));
}

#[tokio::test]
async fn attach_reinserts_a_hub_evicted_while_subscription_was_prepared() {
    let hub = hub_named(&Uuid::new_v4().to_string(), Duration::ZERO);
    let key = hub.key();
    HUBS.lock().await.insert(key.clone(), Arc::clone(&hub));
    {
        let mut state = hub.state.lock().await;
        state.reader = Some(1);
        state.generation = 1;
        state.empty_since = Some(tokio::time::Instant::now());
    }
    assert!(!hub.drain(1).await);
    assert!(!HUBS.lock().await.contains_key(&key));
    let prepared = Prepared {
        grants: Grants {
            access: Access::Local,
            user: "test".to_owned(),
            projects: Vec::new(),
        },
        filter: Filter::default(),
        positions: HashMap::new(),
        completed: HashSet::new(),
    };
    let (sender, _receiver) = mpsc::channel(1);
    let (closed, _close_receiver) = oneshot::channel();
    let (attached, id) = hub.attach(prepared, sender, closed).await;
    assert!(Arc::ptr_eq(&hub, &attached));
    assert_eq!(id, 1);
    assert!(HUBS.lock().await.contains_key(&key));
    assert_eq!(attached.state.lock().await.reader, Some(2));
    HUBS.lock().await.remove(&key);
}

#[tokio::test]
async fn buffered_frames_are_delivered_before_the_closing_error() {
    use http_body_util::BodyExt;

    let run = Uuid::new_v4();
    let (sender, receiver) = mpsc::channel(4);
    let (closed, close_receiver) = oneshot::channel();
    let hub = hub(Duration::from_millis(20));
    sender
        .try_send(Arc::new(item(run, 1)))
        .expect("buffered item");
    sender
        .try_send(Arc::new(item(run, 2)))
        .expect("buffered item");
    closed.send(Close::Slow).expect("close signal");
    drop(sender);
    let response = response(
        Client {
            hub,
            id: 1,
            receiver,
            closed: close_receiver,
        },
        None,
    );
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("collect stream")
        .to_bytes();
    let text = String::from_utf8(bytes.to_vec()).expect("UTF-8 stream");
    let frames = text
        .split("\n\n")
        .filter(|frame| !frame.is_empty())
        .collect::<Vec<_>>();
    assert_eq!(frames.len(), 3, "{text}");
    assert!(frames[0].contains("\"stream_seq\":1"), "{text}");
    assert!(frames[1].contains("\"stream_seq\":2"), "{text}");
    assert!(frames[2].contains("\"retryable\":true"), "{text}");
    assert!(frames[2].contains(":2"), "{text}");
}
