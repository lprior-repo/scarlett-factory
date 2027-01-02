use super::{LeaseClaim, LeaseFencing, MemorySessionStore, SessionStore, StoreError};
use crate::units::run_api::sessions::{Scope, Ulid};
use serde_json::json;

const OWNER: &str = "server-a";

struct Fixture {
    store: std::sync::Arc<MemorySessionStore>,
    scope: Scope,
    run: Ulid,
    session: Ulid,
    turn: Ulid,
    fencing: LeaseFencing,
}

impl Fixture {
    async fn new() -> Self {
        let store = MemorySessionStore::new();
        let scope = Scope::new("org", "project");
        let run = Ulid::new();
        let session = Ulid::new();
        let turn = Ulid::new();
        let fencing = match store
            .claim_lease(&scope, &session, &turn, OWNER)
            .await
            .expect("lease")
        {
            LeaseClaim::Granted(fencing) => fencing,
            LeaseClaim::Held(_) => panic!("lease must be granted"),
        };
        Self {
            store,
            scope,
            run,
            session,
            turn,
            fencing,
        }
    }

    async fn capture(&self, event: serde_json::Value, terminal: bool) -> Result<u64, StoreError> {
        self.store
            .persist_controller_event(
                &self.scope,
                &self.session,
                &self.turn,
                OWNER,
                self.fencing,
                &event,
                terminal,
            )
            .await
    }

    async fn commit(&self, seq: u64, name: &str) -> Result<super::SessionEvent, StoreError> {
        self.store
            .append_fenced_controller(
                &self.scope,
                &self.run,
                &self.session,
                name,
                json!({"turn_id": self.turn.to_string()}),
                jiff::Timestamp::now(),
                &self.turn,
                OWNER,
                self.fencing,
                Some(seq),
            )
            .await
    }

    async fn acknowledge(&self, seq: u64) -> Result<(), StoreError> {
        self.store
            .ack_fenced_controller(
                &self.scope,
                &self.session,
                &self.turn,
                OWNER,
                self.fencing,
                seq,
            )
            .await
    }
}

#[tokio::test]
async fn journal_replays_pending_events_after_a_restart_without_repeating_commits() {
    let fixture = Fixture::new().await;
    let first = fixture
        .capture(json!({"type":"message_start"}), false)
        .await
        .unwrap();
    let second = fixture
        .capture(json!({"type":"message_end"}), true)
        .await
        .unwrap();
    assert_eq!((first, second), (1, 2));
    fixture
        .commit(first, "run.session.assistant_delta")
        .await
        .unwrap();
    let replay = fixture
        .store
        .controller_replay(&fixture.scope, &fixture.session, &fixture.turn)
        .await
        .unwrap();
    assert!(replay.terminal);
    assert_eq!(replay.pending.len(), 1);
    assert_eq!(replay.pending[0].seq, second);
    assert_eq!(replay.pending[0].event, json!({"type":"message_end"}));
    assert!(
        fixture
            .commit(first, "run.session.assistant_delta")
            .await
            .is_err()
    );
    fixture.acknowledge(second).await.unwrap();
    let replay = fixture
        .store
        .controller_replay(&fixture.scope, &fixture.session, &fixture.turn)
        .await
        .unwrap();
    assert!(replay.pending.is_empty());
}

#[tokio::test]
async fn journal_rejects_out_of_order_acknowledgement() {
    let fixture = Fixture::new().await;
    fixture.capture(json!({"type":"one"}), false).await.unwrap();
    fixture.capture(json!({"type":"two"}), false).await.unwrap();
    assert!(matches!(
        fixture.acknowledge(2).await,
        Err(StoreError::InvalidEvent(_))
    ));
    let replay = fixture
        .store
        .controller_replay(&fixture.scope, &fixture.session, &fixture.turn)
        .await
        .unwrap();
    assert_eq!(replay.pending.len(), 2);
}

#[tokio::test]
async fn journal_rejects_stale_owner_and_events_after_terminal() {
    let fixture = Fixture::new().await;
    let terminal = fixture
        .capture(json!({"type":"agent_end"}), true)
        .await
        .unwrap();
    assert!(matches!(
        fixture.capture(json!({"type":"late"}), false).await,
        Err(StoreError::InvalidEvent(_))
    ));
    assert!(matches!(
        fixture
            .store
            .persist_controller_event(
                &fixture.scope,
                &fixture.session,
                &fixture.turn,
                "server-b",
                fixture.fencing,
                &json!({"type":"other"}),
                false,
            )
            .await,
        Err(StoreError::LeaseLost)
    ));
    assert!(matches!(
        fixture
            .store
            .ack_fenced_controller(
                &fixture.scope,
                &fixture.session,
                &fixture.turn,
                "server-b",
                fixture.fencing,
                terminal,
            )
            .await,
        Err(StoreError::LeaseLost)
    ));
    fixture.acknowledge(terminal).await.unwrap();
    assert!(matches!(
        fixture.capture(json!({"type":"next"}), false).await,
        Err(StoreError::InvalidEvent(_))
    ));
    fixture
        .store
        .prune_controller_events(&fixture.scope, &fixture.session, &fixture.turn)
        .await
        .unwrap();
    let replay = fixture
        .store
        .controller_replay(&fixture.scope, &fixture.session, &fixture.turn)
        .await
        .unwrap();
    assert!(replay.pending.is_empty());
    assert!(!replay.terminal);
}

#[tokio::test]
async fn journal_prune_preserves_unacknowledged_events() {
    let fixture = Fixture::new().await;
    fixture.capture(json!({"type":"one"}), false).await.unwrap();
    let terminal = fixture
        .capture(json!({"type":"agent_end"}), true)
        .await
        .unwrap();
    fixture.acknowledge(1).await.unwrap();
    fixture
        .store
        .prune_controller_events(&fixture.scope, &fixture.session, &fixture.turn)
        .await
        .unwrap();
    let replay = fixture
        .store
        .controller_replay(&fixture.scope, &fixture.session, &fixture.turn)
        .await
        .unwrap();
    assert!(replay.terminal);
    assert_eq!(replay.pending.len(), 1);
    assert_eq!(replay.pending[0].seq, terminal);
}

#[tokio::test]
async fn journal_restart_between_capture_and_translation_never_duplicates_events() {
    let fixture = Fixture::new().await;
    fixture
        .store
        .append(
            &fixture.scope,
            &fixture.run,
            &fixture.session,
            "run.session.turn.started",
            json!({"turn_id": fixture.turn.to_string()}),
            jiff::Timestamp::now(),
        )
        .await
        .unwrap();
    let committed = fixture
        .capture(json!({"type":"message_start"}), false)
        .await
        .unwrap();
    fixture
        .commit(committed, "run.session.assistant_delta")
        .await
        .unwrap();
    fixture
        .capture(json!({"type":"message_end"}), true)
        .await
        .unwrap();
    fixture.store.expire_leases_for_test();
    assert_eq!(fixture.store.recover_unfinished().await.unwrap(), 1);
    let replay = fixture
        .store
        .controller_replay(&fixture.scope, &fixture.session, &fixture.turn)
        .await
        .unwrap();
    assert!(replay.pending.is_empty());
    assert!(!replay.terminal);
    let events = fixture
        .store
        .list_from(&fixture.scope, &fixture.session, 1, usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event == "run.session.assistant_delta")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event == "run.session.turn.interrupted")
            .count(),
        1
    );
    assert_eq!(fixture.store.recover_unfinished().await.unwrap(), 0);
}

#[tokio::test]
async fn journal_reports_capacity_exhaustion_instead_of_dropping_events() {
    let fixture = Fixture::new().await;
    for index in 0..super::MAX_CONTROLLER_EVENTS {
        fixture
            .capture(json!({"index":index}), false)
            .await
            .unwrap();
    }
    assert!(matches!(
        fixture.capture(json!({"overflow":true}), false).await,
        Err(StoreError::Persistence(_))
    ));
    let replay = fixture
        .store
        .controller_replay(&fixture.scope, &fixture.session, &fixture.turn)
        .await
        .unwrap();
    assert_eq!(replay.pending.len(), super::MAX_CONTROLLER_EVENTS);
    fixture.acknowledge(1).await.unwrap();
    assert!(fixture.capture(json!({"after":true}), false).await.is_ok());
}

#[tokio::test]
async fn journal_is_scoped_by_org_project_and_turn() {
    let fixture = Fixture::new().await;
    fixture.capture(json!({"type":"one"}), false).await.unwrap();
    let foreign = Scope::new("org", "foreign");
    let replay = fixture
        .store
        .controller_replay(&foreign, &fixture.session, &fixture.turn)
        .await
        .unwrap();
    assert!(replay.pending.is_empty());
    assert!(matches!(
        fixture
            .store
            .persist_controller_event(
                &foreign,
                &fixture.session,
                &fixture.turn,
                OWNER,
                fixture.fencing,
                &json!({"type":"foreign"}),
                false,
            )
            .await,
        Err(StoreError::LeaseLost)
    ));
    let other_turn = Ulid::new();
    let replay = fixture
        .store
        .controller_replay(&fixture.scope, &fixture.session, &other_turn)
        .await
        .unwrap();
    assert!(replay.pending.is_empty());
}
