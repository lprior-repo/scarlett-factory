use std::error::Error;
use std::fmt;

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl Error for StoreError {}

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::platform::{PLATFORM_RECORD_KINDS, PlatformRecord};
use super::store::{
    BLOB_MAX, LogRecord, OpenAccess, RecordLeaseStore, StoreError, digest_hex, end_lease,
    valid_hash, valid_log,
};
use super::*;
use crate::fresh_schema::tests::Lab;
use crate::units::contract::{Family, State};

fn record(seq: u64, value: Value) -> LogRecord {
    let mut object = value.as_object().cloned().unwrap_or_default();
    object.insert("seq".to_owned(), Value::from(seq));
    object.insert("recorded_at".to_owned(), Value::from(100 + seq));
    LogRecord {
        seq,
        recorded_at: 100 + seq,
        record: Value::Object(object),
    }
}

async fn base_run(pool: &PgPool, scope: &ProjectScope, run_id: Uuid) -> Result<(), Box<dyn Error>> {
    let digest = Sha256::digest(run_id.as_bytes()).to_vec();
    sqlx::query("INSERT INTO flow.graph (digest, source, body) VALUES ($1, $2, $3)")
        .bind(&digest)
        .bind("finish: done\nnodes:\n  done:\n    step: noop\n")
        .bind(vec![1_u8])
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO flow.run
             (run_id, shard, project_id, start_key, graph_digest, engine_version)
         VALUES ($1, 0, $2, $3, $4, 1)",
    )
    .bind(run_id)
    .bind(scope.project_id().to_string())
    .bind(format!("run_journal-{run_id}"))
    .bind(&digest)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_runs
             (org, project_id, run_id, request_digest, title)
         VALUES ($1, $2, $3, $4, 'FB17 records')",
    )
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(run_id)
    .bind(&digest)
    .execute(pool)
    .await?;
    Ok(())
}

#[test]
fn all_petri_operations_are_real_surfaces() {
    let operations = crate::units::contract::OPERATIONS
        .iter()
        .filter(|operation| operation.slice == "FB17")
        .collect::<Vec<_>>();
    assert_eq!(operations.len(), 8);
    assert!(operations.iter().all(|operation| {
        operation.family == Family::RunApi && operation.state == State::ExistingSurface
    }));
    assert!(
        OPERATIONS.iter().eq(crate::units::contract::OPERATIONS
            .iter()
            .filter(|operation| operation.slice == "FB17"))
    );
}

#[test]
fn validation_matches_log_and_digest_contracts() {
    for log in ["coordinator", "resources", "execution 0", "execution 18"] {
        assert!(valid_log(log));
    }
    for log in [
        "",
        "engine 1",
        "execution",
        "execution -1",
        "execution 1x",
        "execution  1",
    ] {
        assert!(!valid_log(log), "{log}");
    }
    assert!(valid_hash(&digest_hex(b"records")));
    assert!(valid_hash(&digest_hex(b"records").to_ascii_uppercase()));
    assert!(!valid_hash("xyz"));
    assert!(!valid_hash(&format!("{}0", digest_hex(b"records"))));
}

#[test]
fn record_wire_preserves_the_original_json() {
    let stored = record(3, json!({"kind": "step", "value": [1, 2]}));
    let wire = wire_log_record(&stored).unwrap_or_else(|error| panic!("wire: {error:?}"));
    assert_eq!(wire["seq"], 3);
    assert_eq!(wire["recorded_at"], 103);
    assert_eq!(wire["record"], stored.record);
}

#[test]
fn platform_kinds_round_trip_through_typed_payloads() {
    let run_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let pair_id = "01ARZ3NDEKTSV4RRFFQ69G5FAW";
    let hash = "0".repeat(64);
    let cases = vec![
        (
            "run.created",
            json!({
                "spec": {
                    "run_id": run_id,
                    "settings": {
                        "project": {"name": null, "description": null, "metadata": {}},
                        "workflow": {
                            "name": null,
                            "description": null,
                            "graph": "digraph g {}",
                            "metadata": {}
                        },
                        "run": {}
                    },
                    "graph": {"name": "g"},
                    "provenance": {
                        "subject": {"kind": "system", "system_kind": "engine"}
                    },
                    "admission": {"graph": {"blob": hash, "digest": "graph"}}
                }
            }),
        ),
        ("run.lifecycle", json!({"transition": "submitted"})),
        ("run.title", json!({"title": "Renamed"})),
        ("run.parent", json!({})),
        ("run.archived", json!({})),
        ("run.unarchived", json!({})),
        (
            "run.superseded",
            json!({
                "new_run_id": run_id,
                "target_checkpoint_ordinal": 1,
                "target_node_id": "node",
                "target_visit": 1
            }),
        ),
        (
            "run.notice",
            json!({"level": "info", "code": "notice", "message": "message"}),
        ),
        ("interview.answered", json!({"question": "question"})),
        ("run.branch", json!({})),
        (
            "git.identity",
            json!({"name": "Scarlett", "email": "noreply@run_api.sh", "source": "default"}),
        ),
        ("checkpoint", json!({"execution": 1, "firing": 2})),
        (
            "artifact.collected",
            json!({
                "execution": 1,
                "firing": 2,
                "attempt": 1,
                "path": "path/to/file",
                "blob": hash,
                "digest": hash,
                "bytes": 1
            }),
        ),
        ("run.diff", json!({})),
        (
            "pull_request.requested",
            json!({"creation_id": run_id, "model": "model"}),
        ),
        (
            "pull_request.created",
            json!({"number": 1, "owner": "owner", "repo": "repo", "html_url": "url"}),
        ),
        ("pull_request.failed", json!({"error": "error"})),
        (
            "pull_request.linked",
            json!({"owner": "owner", "repo": "repo", "number": 1}),
        ),
        (
            "pull_request.unlinked",
            json!({"owner": "owner", "repo": "repo", "number": 1}),
        ),
        (
            "notification.sent",
            json!({"route": "route", "event": "event"}),
        ),
        (
            "run.paired",
            json!({"pair_id": pair_id, "target": {"stage_id": "node@1", "node_label": "label"}}),
        ),
    ];
    assert_eq!(cases.len(), PLATFORM_RECORD_KINDS.len());
    for (index, (kind, payload)) in cases.into_iter().enumerate() {
        assert_eq!(PLATFORM_RECORD_KINDS[index].as_str(), kind);
        let mut record = payload.as_object().cloned().unwrap_or_default();
        record.insert("kind".to_owned(), Value::from(kind));
        let parsed: PlatformRecord = serde_json::from_value(Value::Object(record))
            .unwrap_or_else(|error| panic!("{kind} did not deserialize: {error}"));
        assert_eq!(parsed.kind().as_str(), kind);
        let encoded = serde_json::to_value(&parsed)
            .unwrap_or_else(|error| panic!("{kind} did not serialize: {error}"));
        assert_eq!(encoded["kind"], Value::from(kind));
        let reparsed: PlatformRecord = serde_json::from_value(encoded)
            .unwrap_or_else(|error| panic!("{kind} did not round-trip: {error}"));
        assert_eq!(reparsed, parsed, "{kind} changed payload");
    }
}

#[test]
fn platform_records_reject_unknown_kinds_and_invalid_payloads() {
    for invalid in [
        json!({"kind": "run.unknown"}),
        json!({"kind": "run.title"}),
        json!({"kind": "run.notice", "level": "loud", "code": "c", "message": "m"}),
        json!({"kind": "run.title", "title": 1}),
        json!({"kind": "run.paired", "pair_id": "not-a-ulid", "target": {"stage_id": "node@1", "node_label": "l"}}),
        json!({"kind": "checkpoint", "execution": -1, "firing": 2}),
        json!({"not_kind": "run.title", "title": "t"}),
    ] {
        let result = serde_json::from_value::<PlatformRecord>(invalid.clone());
        assert!(result.is_err(), "accepted {invalid}");
    }
    for kind in ["run.unknown", "run.created ", "Run.Created", ""] {
        assert!(
            super::platform::PlatformRecordKind::parse(kind).is_none(),
            "{kind}"
        );
    }
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn store_enforces_leases_atomic_appends_blobs_and_project_scope() -> Result<(), Box<dyn Error>>
{
    let Some(lab) = Lab::open("fb17petri").await? else {
        return Ok(());
    };
    let result = async {
        let store = RecordLeaseStore::new(lab.pool.clone());
        let scope = ProjectScope::new("org-a", Uuid::new_v4());
        let foreign = ProjectScope::new("org-a", Uuid::new_v4());
        let run_id = Uuid::new_v4();
        base_run(&lab.pool, &scope, run_id).await?;

        assert!(matches!(
            store
                .open(&foreign, run_id, OpenAccess::Create("foreign"), 0)
                .await,
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store
                .open(&scope, Uuid::new_v4(), OpenAccess::Create("missing"), 0)
                .await,
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.open(&foreign, run_id, OpenAccess::Read, 0).await,
            Err(StoreError::NotFound)
        ));
        let missing_run = Uuid::new_v4();
        for access in [
            OpenAccess::Create("owner"),
            OpenAccess::Write("owner"),
            OpenAccess::Read,
        ] {
            let foreign = store.open(&foreign, run_id, access, 0).await;
            let missing = store.open(&scope, missing_run, access, 0).await;
            assert_eq!(
                foreign, missing,
                "foreign and missing runs must answer identically for {access:?}"
            );
            assert!(matches!(foreign, Err(StoreError::NotFound)), "{access:?}");
        }
        store
            .open(&scope, run_id, OpenAccess::Create("old"), 0)
            .await
            .expect("open old");
        assert!(matches!(
            store
                .open(&scope, run_id, OpenAccess::Create("old"), 0)
                .await,
            Err(StoreError::Exists)
        ));
        assert!(matches!(
            store.open(&scope, run_id, OpenAccess::Write("new"), 1).await,
            Err(StoreError::Leased(owner)) if owner == "old"
        ));
        store
            .open(&scope, run_id, OpenAccess::Write("old"), i64::MAX)
            .await?;
        store
            .open(&scope, run_id, OpenAccess::Write("old"), 0)
            .await?;
        store.release(&scope, run_id, "old").await?;
        assert!(matches!(
            store
                .append_records(
                    &scope,
                    run_id,
                    "old",
                    "coordinator",
                    &[record(0, json!({"n": 0}))],
                )
                .await,
            Err(StoreError::StaleOwner)
        ));
        store
            .open(&scope, run_id, OpenAccess::Write("new"), 1)
            .await?;
        assert!(matches!(
            store
                .append_records(
                    &scope,
                    run_id,
                    "old",
                    "coordinator",
                    &[record(0, json!({"n": 0}))],
                )
                .await,
            Err(StoreError::StaleOwner)
        ));

        let first = record(0, json!({"n": 0}));
        let second = record(1, json!({"n": 1}));
        store
            .append_records(
                &scope,
                run_id,
                "new",
                "coordinator",
                &[first.clone(), second.clone()],
            )
            .await?;
        store
            .append_records(
                &scope,
                run_id,
                "new",
                "coordinator",
                &[first.clone(), second.clone()],
            )
            .await?;
        assert_eq!(
            store.list_records(&scope, run_id, "coordinator").await?,
            vec![first.clone(), second.clone()]
        );
        assert!(matches!(
            store
                .append_records(
                    &scope,
                    run_id,
                    "new",
                    "coordinator",
                    &[record(3, json!({"n": 3}))],
                )
                .await,
            Err(StoreError::Conflict { seq: 3, .. })
        ));
        assert!(matches!(
            store
                .append_records(
                    &scope,
                    run_id,
                    "new",
                    "coordinator",
                    &[record(2, json!({"n": 2})), record(4, json!({"n": 4}))],
                )
                .await,
            Err(StoreError::Conflict { seq: 4, .. })
        ));
        assert_eq!(
            store
                .list_records(&scope, run_id, "coordinator")
                .await?
                .len(),
            2
        );
        assert!(matches!(
            store
                .append_records(
                    &scope,
                    run_id,
                    "new",
                    "coordinator",
                    &[record(0, json!({"n": 99}))],
                )
                .await,
            Err(StoreError::Conflict { seq: 0, .. })
        ));

        let bytes = b"content addressed record bytes";
        let hash = store
            .write_blob(&scope, run_id, "new", bytes, 2_000)
            .await?;
        assert_eq!(hash, digest_hex(bytes));
        assert_eq!(store.read_blob(&scope, run_id, &hash).await?, bytes);
        let other_run = Uuid::new_v4();
        base_run(&lab.pool, &scope, other_run).await?;
        store
            .open(&scope, other_run, OpenAccess::Create("other"), 0)
            .await?;
        assert!(matches!(
            store.read_blob(&scope, other_run, &hash).await,
            Err(StoreError::BlobNotFound)
        ));
        assert_eq!(
            store
                .write_blob(&scope, run_id, "new", bytes, 2_001)
                .await?,
            hash
        );
        assert!(matches!(
            store
                .write_blob(&scope, run_id, "new", &vec![0_u8; BLOB_MAX + 1], 2_002)
                .await,
            Err(StoreError::BlobTooLarge)
        ));
        assert!(matches!(
            store
                .read_blob(&scope, run_id, &digest_hex(b"absent"))
                .await,
            Err(StoreError::BlobNotFound)
        ));
        assert!(matches!(
            store.read_blob(&foreign, run_id, &hash).await,
            Err(StoreError::NotFound)
        ));
        sqlx::query(
            "UPDATE public.scarlett_run_record_blobs SET data = $1 WHERE run_id = $2 AND hash = $3",
        )
        .bind(b"corrupted".as_slice())
        .bind(run_id)
        .bind(&hash)
        .execute(&lab.pool)
        .await?;
        assert!(matches!(
            store.read_blob(&scope, run_id, &hash).await,
            Err(StoreError::BlobIntegrity)
        ));

        let platform = store
            .append_platform_record(
                &scope,
                run_id,
                &json!({"kind": "run.title", "title": "Renamed"}),
                "run.title",
                Some(2),
                Some(3),
                2_008,
            )
            .await?;
        assert_eq!(platform.seq, 1);
        assert_eq!(platform.execution, Some(2));
        assert_eq!(platform.firing, Some(3));
        assert!(matches!(
            store
                .append_platform_record(
                    &foreign,
                    run_id,
                    &json!({"kind": "run.title"}),
                    "run.title",
                    None,
                    None,
                    2_009
                )
                .await,
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store.list_records(&foreign, run_id, "coordinator").await,
            Err(StoreError::NotFound)
        ));
        assert!(matches!(
            store
                .append_records(&foreign, run_id, "new", "coordinator", &[])
                .await,
            Err(StoreError::NotFound)
        ));
        let exit_run = Uuid::new_v4();
        base_run(&lab.pool, &scope, exit_run).await?;
        store
            .open(&scope, exit_run, OpenAccess::Create("exit-owner"), 0)
            .await?;
        let mut transaction = lab.pool.begin().await?;
        end_lease(&mut transaction, &scope, exit_run, "someone-else").await?;
        transaction.commit().await?;
        store
            .open(&scope, exit_run, OpenAccess::Write("exit-owner"), 1)
            .await?;
        let mut transaction = lab.pool.begin().await?;
        end_lease(&mut transaction, &scope, exit_run, "exit-owner").await?;
        transaction.commit().await?;
        assert!(matches!(
            store
                .append_records(
                    &scope,
                    exit_run,
                    "exit-owner",
                    "coordinator",
                    &[record(0, json!({"n": 0}))],
                )
                .await,
            Err(StoreError::StaleOwner)
        ));
        store
            .open(&scope, exit_run, OpenAccess::Write("next-owner"), 2)
            .await?;
        store
            .append_records(
                &scope,
                exit_run,
                "next-owner",
                "coordinator",
                &[record(0, json!({"n": 0}))],
            )
            .await?;
        Ok::<_, Box<dyn Error>>(())
    }
    .await;
    let cleanup = lab.finish().await;
    result.and(cleanup)
}
