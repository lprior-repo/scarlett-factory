//! Disposable, end-to-end action-flight trial. It never starts a live run or
//! contacts an action provider; it exercises the PostgreSQL ledger and local
//! content-addressed ArtifactStore only.
//!
//! Run with SCARLETT_ACTION_FLIGHT_TRIAL_DISPOSABLE_DB=yes and
//! SCARLETT_ACTION_FLIGHT_TRIAL_DATABASE_URL pointing at an admin database on
//! a disposable PostgreSQL cluster with permission to create/drop databases. The
//! trial creates a uniquely named database and private schema, then drops both.

use std::error::Error;
use std::io;
use std::sync::Arc;
use std::time::Duration;

#[path = "support/trial_safety.rs"]
mod trial_safety;

use ring::signature::KeyPair;
use scarlett_runtime::artifacts::ArtifactStore;
use scarlett_runtime::artifacts::access::{
    ArtifactAccessScope, AuthorizedAccess, encode_signed_binding, signed_scope_payload,
};
use scarlett_runtime::artifacts::action_key::{ActionIdentity, ActionInputs};
use scarlett_runtime::artifacts::flight::{
    ActionFlightLedger, ActionLease, ClaimResult, FlightError,
};
use sqlx::{Connection, PgConnection, PgPool, postgres::PgConnectOptions, postgres::PgPoolOptions};
use tokio::sync::{Barrier, oneshot};
use tokio::task::JoinHandle;
use uuid::Uuid;

type TrialResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

const CONTENT: &[u8] = b"identical artifact from concurrent action workers";
const TEST_SIGNER_SEED: [u8; 32] = [7; 32];

fn main() -> TrialResult<()> {
    tokio::runtime::Builder::new_multi_thread()
        .max_blocking_threads(2)
        .enable_all()
        .build()?
        .block_on(run_trial_main())
}

async fn run_trial_main() -> TrialResult<()> {
    let admin_options = disposable_database_options()?;
    let mut admin = PgConnection::connect_with(&admin_options).await?;
    let database = format!(
        "saf_{}_{}",
        std::process::id(),
        &Uuid::new_v4().simple().to_string()[..24]
    );
    let schema = format!("scarlett_action_flight_trial_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&mut admin)
        .await?;

    let trial_database = admin_options.database(&database);
    let trial_schema = schema.clone();
    let trial =
        match tokio::spawn(
            async move { run_in_private_database(trial_database, &trial_schema).await },
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(source) => Err(io::Error::other(format!(
                "private-database trial task panicked or was cancelled: {source}"
            ))
            .into()),
        };
    let cleanup = sqlx::query(&format!(
        "DROP DATABASE IF EXISTS \"{database}\" WITH (FORCE)"
    ))
    .execute(&mut admin)
    .await
    .map(|_| ());

    match (trial, cleanup) {
        (Ok(()), Ok(())) => {
            println!(
                "Action-flight trial passed: independent subscriber cancellation, producer-loss recovery, stale fencing, and one accepted identical-content publication."
            );
            Ok(())
        }
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(error.into()),
        (Err(trial_error), Err(cleanup_error)) => Err(io::Error::other(format!(
            "trial failed ({trial_error}); scratch-database cleanup also failed ({cleanup_error})"
        ))
        .into()),
    }
}

fn disposable_database_options() -> TrialResult<PgConnectOptions> {
    trial_safety::disposable_database_options(
        std::env::var("SCARLETT_ACTION_FLIGHT_TRIAL_DISPOSABLE_DB").ok(),
        std::env::var("SCARLETT_ACTION_FLIGHT_TRIAL_DATABASE_URL").ok(),
        "SCARLETT_ACTION_FLIGHT_TRIAL_DISPOSABLE_DB",
        "SCARLETT_ACTION_FLIGHT_TRIAL_DATABASE_URL",
    )
}

async fn run_in_private_database(options: PgConnectOptions, schema: &str) -> TrialResult<()> {
    let mut setup = PgConnection::connect_with(&options).await?;
    sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
        .execute(&mut setup)
        .await?;
    let trial_options = options.clone();
    let trial_schema = schema.to_owned();
    let trial = match tokio::spawn(async move {
        run_in_private_schema(trial_options, &trial_schema).await
    })
    .await
    {
        Ok(outcome) => outcome,
        Err(source) => Err(io::Error::other(format!(
            "private-schema trial task panicked or was cancelled: {source}"
        ))
        .into()),
    };
    let cleanup = sqlx::query(&format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"))
        .execute(&mut setup)
        .await
        .map(|_| ());
    match (trial, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) => Err(error),
        (Ok(()), Err(error)) => Err(error.into()),
        (Err(trial_error), Err(cleanup_error)) => Err(io::Error::other(format!(
            "trial failed ({trial_error}); private-schema cleanup also failed ({cleanup_error})"
        ))
        .into()),
    }
}

async fn run_in_private_schema(options: PgConnectOptions, schema: &str) -> TrialResult<()> {
    // The generated schema name contains only a fixed prefix and UUID hex, so
    // quoting it here is safe. Setting search_path on every pool connection
    // keeps ledger DDL and all subsequent operations inside this private schema.
    let search_path = schema.to_owned();
    let pool = PgPoolOptions::new()
        .max_connections(6)
        .after_connect(move |connection, _meta| {
            let schema = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO \"{schema}\""))
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?;

    let trial_pool = pool.clone();
    let expected_schema = schema.to_owned();
    let outcome =
        match tokio::spawn(async move { run_trial(&trial_pool, &expected_schema).await }).await {
            Ok(outcome) => outcome,
            Err(source) => Err(io::Error::other(format!(
                "action-flight trial task panicked or was cancelled: {source}"
            ))
            .into()),
        };
    pool.close().await;
    outcome
}

fn trial_access(
    store: &ArtifactStore,
    tenant: &str,
    resource: &str,
) -> TrialResult<AuthorizedAccess> {
    let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&TEST_SIGNER_SEED)
        .map_err(|_| io::Error::other("invalid test signing seed"))?;
    let scope = ArtifactAccessScope::new(tenant, resource)?;
    let signature = private.sign(&signed_scope_payload(&scope));
    let envelope = encode_signed_binding(&scope, signature.as_ref())?;
    Ok(store.authorize_signed_binding(&envelope)?)
}
async fn run_trial(pool: &PgPool, expected_schema: &str) -> TrialResult<()> {
    let current_schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(pool)
        .await?;
    if current_schema != expected_schema {
        return Err(io::Error::other(format!(
            "expected action-flight trial schema {expected_schema}, got {current_schema}"
        ))
        .into());
    }
    let ledger = ActionFlightLedger::new(pool.clone());
    ledger.initialize().await?;
    let public_key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&TEST_SIGNER_SEED)
        .map_err(|_| io::Error::other("invalid test signing seed"))?
        .public_key()
        .as_ref()
        .to_vec();
    let directory = tempfile::tempdir()?;
    let store = Arc::new(ArtifactStore::initialize_with_trusted_caller_authority(
        directory.path(),
        &public_key,
    )?);
    let access = trial_access(&store, "trial-tenant", "trial-repository")?;
    let inputs = pinned_trial_inputs()?;
    let action_key = inputs
        .digest()
        .ok_or_else(|| io::Error::other("pinned trial inputs unexpectedly have no digest"))?;

    exercise_subscriber_cancellation(&ledger, &inputs).await?;
    let stale_probe = crash_generation_one_worker(pool, &ledger, &inputs).await?;
    assert_eq!(ledger.subscriber_count(&inputs).await?, 1);
    assert!(
        !ledger
            .cancel_subscription(&inputs, "trial-cancelled-follower")
            .await?,
        "cancelling a departed subscriber must not remove the survivor"
    );
    assert_eq!(ledger.subscriber_count(&inputs).await?, 1);
    let recovered = recover_generation_two(&ledger, &inputs).await?;
    assert_eq!(recovered.action_key(), action_key);
    assert_eq!(ledger.subscriber_count(&inputs).await?, 1);
    assert!(matches!(
        ledger
            .claim(
                &inputs,
                "trial-second-recovered-worker",
                Duration::from_secs(1)
            )
            .await?,
        ClaimResult::Busy { generation: 2, .. }
    ));

    let stale_digest =
        store.put_scoped(&access, b"discarded output from crashed generation one")?;
    assert_typed_stale_generation(
        &ledger,
        &stale_probe,
        &store,
        &access,
        action_key,
        &stale_digest,
    )
    .await?;

    let (digest, accepted_count) =
        race_identical_publication(pool, &store, &recovered, &access).await?;
    assert_eq!(accepted_count, 1);
    assert_eq!(store.get_scoped(&digest, &access)?.as_slice(), CONTENT);
    assert_eq!(
        ledger.lookup(&inputs, &store, &access).await?.as_ref(),
        Some(&digest)
    );
    assert!(matches!(
        ledger
            .claim(&inputs, "trial-after-publication", Duration::from_secs(1))
            .await?,
        ClaimResult::Published { artifact_digest } if artifact_digest == digest
    ));
    assert_eq!(ledger.subscriber_count(&inputs).await?, 1);
    let [first_content, second_content, third_content] =
        distinct_contents_in_same_artifact_shard()?;
    let first_independent_inputs = inputs.clone().generator(ActionIdentity::immutable(
        "trial-independent-publication-one",
    ));
    let second_independent_inputs = inputs.clone().generator(ActionIdentity::immutable(
        "trial-independent-publication-two",
    ));
    let third_independent_inputs = inputs.clone().generator(ActionIdentity::immutable(
        "trial-independent-publication-three",
    ));
    race_distinct_action_publications(
        pool,
        &store,
        &access,
        [
            &first_independent_inputs,
            &second_independent_inputs,
            &third_independent_inputs,
        ],
        [&first_content, &second_content, &third_content],
    )
    .await?;
    Ok(())
}

async fn exercise_subscriber_cancellation(
    ledger: &ActionFlightLedger,
    inputs: &ActionInputs,
) -> TrialResult<()> {
    let surviving = ledger
        .subscribe(inputs, "trial-surviving-subscriber")
        .await?;
    let follower = ledger.subscribe(inputs, "trial-cancelled-follower").await?;
    assert!(
        surviving.inserted(),
        "surviving subscriber was not inserted"
    );
    assert!(follower.inserted(), "follower subscriber was not inserted");
    assert_eq!(follower.subscriber_count(), 2);
    assert!(
        ledger
            .cancel_subscription(inputs, "trial-cancelled-follower")
            .await?
    );
    assert_eq!(ledger.subscriber_count(inputs).await?, 1);
    let repeated = ledger
        .subscribe(inputs, "trial-surviving-subscriber")
        .await?;
    assert!(
        !repeated.inserted(),
        "surviving subscriber identity was lost"
    );
    assert_eq!(repeated.subscriber_count(), 1);
    Ok(())
}

fn spawn_crashed_worker(
    pool: &PgPool,
    inputs: &ActionInputs,
) -> (
    JoinHandle<()>,
    oneshot::Receiver<Result<ActionLease, String>>,
) {
    let (lease_sender, lease_receiver) = oneshot::channel();
    let ledger = ActionFlightLedger::new(pool.clone());
    let inputs = inputs.clone();
    let worker = tokio::spawn(async move {
        let lease = match ledger
            .claim(&inputs, "trial-crashed-worker", Duration::from_secs(3))
            .await
        {
            Ok(ClaimResult::Acquired(lease)) => lease,
            Ok(other) => {
                let _ =
                    lease_sender.send(Err(format!("expected initial acquisition, got {other:?}")));
                return;
            }
            Err(error) => {
                let _ = lease_sender.send(Err(error.to_string()));
                return;
            }
        };
        if lease.generation() != 1 {
            let _ = lease_sender.send(Err(format!(
                "expected initial generation 1, got {}",
                lease.generation()
            )));
            return;
        }
        if lease_sender.send(Ok(lease.clone())).is_ok() {
            std::future::pending::<()>().await;
        }
    });
    (worker, lease_receiver)
}

async fn crash_generation_one_worker(
    pool: &PgPool,
    ledger: &ActionFlightLedger,
    inputs: &ActionInputs,
) -> TrialResult<ActionLease> {
    let (worker, receiver) = spawn_crashed_worker(pool, inputs);
    let stale_probe = receiver
        .await
        .map_err(|error| {
            io::Error::other(format!(
                "crashed worker ended before lease capture: {error}"
            ))
        })?
        .map_err(io::Error::other)?;
    match ledger
        .claim(inputs, "trial-premature-takeover", Duration::from_secs(1))
        .await?
    {
        ClaimResult::Busy { generation: 1, .. } => {}
        other => {
            return Err(io::Error::other(format!(
                "expected generation one to stay leased before worker crash, got {other:?}"
            ))
            .into());
        }
    }
    worker.abort();
    match worker.await {
        Err(error) if error.is_cancelled() => Ok(stale_probe),
        outcome => Err(io::Error::other(format!(
            "expected the generation-one worker to be aborted, got {outcome:?}"
        ))
        .into()),
    }
}

async fn recover_generation_two(
    ledger: &ActionFlightLedger,
    inputs: &ActionInputs,
) -> TrialResult<ActionLease> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match ledger
                .claim(inputs, "trial-recovered-worker", Duration::from_secs(30))
                .await
                .map_err(|error| io::Error::other(error.to_string()))?
            {
                ClaimResult::Acquired(lease) => break Ok(lease),
                ClaimResult::Busy { generation: 1, .. } => {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                other => {
                    break Err(io::Error::other(format!(
                        "unexpected outcome while waiting for crashed lease to expire: {other:?}"
                    ))
                    .into());
                }
            }
        }
    })
    .await
    .map_err(|_| io::Error::other("timed out waiting for crashed generation-one lease to expire"))?
}

async fn assert_typed_stale_generation(
    ledger: &ActionFlightLedger,
    stale_probe: &ActionLease,
    store: &ArtifactStore,
    access: &AuthorizedAccess,
    action_key: [u8; 32],
    digest: &str,
) -> TrialResult<()> {
    match ledger.publish(stale_probe, digest, store, access).await {
        Err(FlightError::StaleGeneration {
            action_key: found_key,
            expected_generation,
            actual_generation,
        }) => {
            assert_eq!(found_key, action_key);
            assert_eq!(expected_generation, 1);
            assert_eq!(actual_generation, 2);
            Ok(())
        }
        other => Err(io::Error::other(format!(
            "expected typed stale-generation rejection for 1 -> 2, got {other:?}"
        ))
        .into()),
    }
}

async fn race_distinct_action_publications(
    pool: &PgPool,
    store: &Arc<ArtifactStore>,
    access: &AuthorizedAccess,
    inputs: [&ActionInputs; 3],
    contents: [&[u8]; 3],
) -> TrialResult<()> {
    let ledger = ActionFlightLedger::new(pool.clone());
    let first_lease =
        claim_independent_lease(&ledger, inputs[0], "trial-independent-worker-one").await?;
    let second_lease =
        claim_independent_lease(&ledger, inputs[1], "trial-independent-worker-two").await?;
    let third_lease =
        claim_independent_lease(&ledger, inputs[2], "trial-independent-worker-three").await?;
    let leases = [first_lease, second_lease, third_lease];
    let [first_key, second_key, third_key] = inputs.map(|action_inputs| {
        action_inputs
            .digest()
            .ok_or_else(|| io::Error::other("independent inputs unexpectedly have no digest"))
    });
    let keys = [first_key?, second_key?, third_key?];
    for index in 0..3 {
        assert_eq!(leases[index].action_key(), keys[index]);
        assert_eq!(leases[index].generation(), 1);
    }
    assert_ne!(keys[0], keys[1]);
    assert_ne!(keys[0], keys[2]);
    assert_ne!(keys[1], keys[2]);

    let digests = [
        store.put_scoped(access, contents[0])?,
        store.put_scoped(access, contents[1])?,
        store.put_scoped(access, contents[2])?,
    ];
    assert_ne!(digests[0], digests[1]);
    assert_ne!(digests[0], digests[2]);
    assert_ne!(digests[1], digests[2]);
    assert_eq!(&digests[0][..2], &digests[1][..2]);
    assert_eq!(&digests[0][..2], &digests[2][..2]);
    let barrier = Arc::new(Barrier::new(3));
    let first_barrier = Arc::clone(&barrier);
    let second_barrier = Arc::clone(&barrier);
    let third_barrier = Arc::clone(&barrier);
    let first_publish = async {
        first_barrier.wait().await;
        ledger.publish(&leases[0], &digests[0], store, access).await
    };
    let second_publish = async {
        second_barrier.wait().await;
        ledger.publish(&leases[1], &digests[1], store, access).await
    };
    let third_publish = async {
        third_barrier.wait().await;
        ledger.publish(&leases[2], &digests[2], store, access).await
    };
    let (first, second, third) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(first_publish, second_publish, third_publish)
    })
    .await
    .map_err(|_| io::Error::other("timed out racing independent action publications"))?;
    let accepted = [first?, second?, third?];
    assert!(
        accepted[0],
        "first independent action publication was rejected"
    );
    assert!(
        accepted[1],
        "second independent action publication was rejected"
    );
    assert!(
        accepted[2],
        "third independent action publication was rejected"
    );
    for index in 0..3 {
        assert_eq!(
            ledger.lookup(inputs[index], store, access).await?.as_ref(),
            Some(&digests[index])
        );
        assert!(matches!(
            ledger
                .claim(
                    inputs[index],
                    "trial-after-independent-publication",
                    Duration::from_secs(1)
                )
                .await?,
            ClaimResult::Published { artifact_digest } if artifact_digest == digests[index]
        ));
        assert_eq!(
            store.get_scoped(&digests[index], access)?.as_slice(),
            contents[index]
        );
    }
    Ok(())
}

async fn claim_independent_lease(
    ledger: &ActionFlightLedger,
    inputs: &ActionInputs,
    owner: &str,
) -> TrialResult<ActionLease> {
    match ledger.claim(inputs, owner, Duration::from_secs(30)).await? {
        ClaimResult::Acquired(lease) => Ok(lease),
        other => Err(io::Error::other(format!(
            "expected independent lease for {owner}, got {other:?}"
        ))
        .into()),
    }
}

async fn race_identical_publication(
    pool: &PgPool,
    store: &Arc<ArtifactStore>,
    lease: &ActionLease,
    access: &AuthorizedAccess,
) -> TrialResult<(String, u8)> {
    let artifact_barrier = Arc::new(Barrier::new(2));
    let publish_barrier = Arc::new(Barrier::new(2));
    let left = tokio::spawn(race_identical_publish(
        pool.clone(),
        Arc::clone(store),
        Arc::clone(&artifact_barrier),
        Arc::clone(&publish_barrier),
        lease.clone(),
        access.clone(),
    ));
    let right = tokio::spawn(race_identical_publish(
        pool.clone(),
        Arc::clone(store),
        artifact_barrier,
        publish_barrier,
        lease.clone(),
        access.clone(),
    ));
    let (left, right) = tokio::join!(left, right);
    let (left_digest, left_accepted) = left??;
    let (right_digest, right_accepted) = right??;
    assert_eq!(
        left_digest, right_digest,
        "identical bytes must share one digest"
    );
    Ok((
        left_digest,
        u8::from(left_accepted) + u8::from(right_accepted),
    ))
}

fn pinned_trial_inputs() -> TrialResult<ActionInputs> {
    // Model a fully resolved local fixture action: its tenant, trust, producer,
    // execution environment, generator, test manifest, policy, and payload are
    // all pinned identities; repository/build-specific inputs do not apply.
    let payload_identity = blake3::hash(CONTENT).to_hex().to_string();
    let trial_source_identity = blake3::hash(include_bytes!("action_flight_trial.rs"))
        .to_hex()
        .to_string();
    let host_identity = format!("host:{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    Ok(ActionInputs::new()
        .tenant(ActionIdentity::immutable(
            "tenant:isolated-action-flight-trial",
        ))
        .trust(ActionIdentity::immutable("trust:trusted-local-trial"))
        .producer(ActionIdentity::immutable("producer:action-flight-trial"))
        .repository(ActionIdentity::absent())
        .base(ActionIdentity::absent())
        .candidate(ActionIdentity::absent())
        .lockfile(ActionIdentity::absent())
        .compiler(ActionIdentity::absent())
        .system_image(ActionIdentity::absent())
        .target(ActionIdentity::absent())
        .features(ActionIdentity::absent())
        .flags(ActionIdentity::absent())
        .environment(ActionIdentity::immutable(host_identity))
        .generator(ActionIdentity::immutable(format!(
            "trial-source:{trial_source_identity}"
        )))
        .tests(ActionIdentity::immutable(format!(
            "trial-assertions:{trial_source_identity}"
        )))
        .policy(ActionIdentity::immutable(
            "policy:disposable-pg-local-store-only-v1",
        ))
        .external(
            "trial-payload-blake3",
            ActionIdentity::immutable(payload_identity),
        )?)
}

fn distinct_contents_in_same_artifact_shard() -> TrialResult<[Vec<u8>; 3]> {
    let mut seen = [[usize::MAX; 3]; 256];
    let mut counts = [0usize; 256];
    for candidate in 0usize..=512 {
        let content = format!("independent action artifact candidate {candidate}");
        let shard = usize::from(blake3::hash(content.as_bytes()).as_bytes()[0]);
        if counts[shard] == 2 {
            let first = format!("independent action artifact candidate {}", seen[shard][0]);
            let second = format!("independent action artifact candidate {}", seen[shard][1]);
            if blake3::hash(first.as_bytes()) == blake3::hash(second.as_bytes())
                || blake3::hash(first.as_bytes()) == blake3::hash(content.as_bytes())
                || blake3::hash(second.as_bytes()) == blake3::hash(content.as_bytes())
            {
                return Err(io::Error::other(
                    "distinct shard vectors unexpectedly have identical digests",
                )
                .into());
            }
            return Ok([
                first.into_bytes(),
                second.into_bytes(),
                content.into_bytes(),
            ]);
        }
        seen[shard][counts[shard]] = candidate;
        counts[shard] += 1;
    }
    Err(io::Error::other("bounded artifact shard search failed").into())
}

async fn race_identical_publish(
    pool: PgPool,
    store: Arc<ArtifactStore>,
    artifact_barrier: Arc<Barrier>,
    publish_barrier: Arc<Barrier>,
    lease: ActionLease,
    access: AuthorizedAccess,
) -> TrialResult<(String, bool)> {
    artifact_barrier.wait().await;
    let writer_store = Arc::clone(&store);
    let writer_access = access.clone();
    let digest =
        tokio::task::spawn_blocking(move || writer_store.put_scoped(&writer_access, CONTENT))
            .await??;
    publish_barrier.wait().await;
    let ledger = ActionFlightLedger::new(pool);
    let accepted = ledger.publish(&lease, &digest, &store, &access).await?;
    Ok((digest, accepted))
}
