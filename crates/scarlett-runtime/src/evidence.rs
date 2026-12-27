use std::{io, time::Duration};

use sqlx::PgPool;

use crate::artifacts::{
    ArtifactStore,
    access::AuthorizedAccess,
    action_key::{ActionIdentity, ActionInputs},
    flight::{ActionFlightLedger, ClaimResult, FlightError},
    tree::{TreeEntry, TreeEntryKind},
};

#[derive(Debug, thiserror::Error)]
pub enum EvidenceFlightError {
    #[error("flight publication failed: {0}")]
    Flight(#[from] FlightError),
    #[error("artifact store failed: {0}")]
    Artifact(#[from] io::Error),
    #[error("action inputs do not have a stable digest")]
    InvalidActionInputs,
    #[error("another worker holds the action lease")]
    Busy,
    #[error("flight publication was not accepted")]
    NotAccepted,
}

const CLAIM_DEADLINE: Duration = Duration::from_secs(30);

fn evidence_entry(digest: String) -> TreeEntry {
    TreeEntry {
        path: b"evidence".to_vec(),
        mode: 0o644,
        kind: TreeEntryKind::File { digest },
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn publish_verification_evidence(
    pool: &PgPool,
    store: &ArtifactStore,
    access: &AuthorizedAccess,
    owner_id: &str,
    tree: &str,
    base: &str,
    toolchain: &str,
    passed: u64,
    artifact: &str,
    evidence: &[u8],
) -> Result<(), EvidenceFlightError> {
    let evidence_digest = blake3::hash(evidence).to_hex().to_string();
    let scope = access.scope();
    let inputs = ActionInputs::new()
        .tenant(ActionIdentity::immutable(scope.tenant()))
        .trust(ActionIdentity::immutable("scarlett-verifier"))
        .producer(ActionIdentity::immutable("scarlett-verifier"))
        .repository(ActionIdentity::immutable(scope.resource()))
        .base(ActionIdentity::immutable(base))
        .candidate(ActionIdentity::immutable(artifact))
        .compiler(ActionIdentity::immutable(toolchain))
        .lockfile(ActionIdentity::absent())
        .system_image(ActionIdentity::absent())
        .target(ActionIdentity::absent())
        .features(ActionIdentity::absent())
        .flags(ActionIdentity::absent())
        .environment(ActionIdentity::absent())
        .generator(ActionIdentity::absent())
        .tests(ActionIdentity::immutable(passed.to_string()))
        .policy(ActionIdentity::immutable("scarlett-cargo-v1"))
        .external(
            "evidence",
            ActionIdentity::immutable(evidence_digest.clone()),
        )
        .map_err(|_| EvidenceFlightError::InvalidActionInputs)?
        .external("candidate_tree", ActionIdentity::immutable(tree))
        .map_err(|_| EvidenceFlightError::InvalidActionInputs)?;
    if inputs.digest().is_none() {
        return Err(EvidenceFlightError::InvalidActionInputs);
    }
    let ledger = ActionFlightLedger::new(pool.clone());
    ledger.initialize().await?;
    let deadline = tokio::time::Instant::now() + CLAIM_DEADLINE;
    let mut backoff = Duration::from_millis(100);
    loop {
        match ledger
            .claim(&inputs, owner_id, Duration::from_secs(300))
            .await?
        {
            ClaimResult::Published { artifact_digest } => {
                let expected = [evidence_entry(evidence_digest)];
                if store.get_tree_scoped(&artifact_digest, access)? != expected {
                    return Err(EvidenceFlightError::Artifact(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "published evidence tree does not match evidence digest",
                    )));
                }
                return Ok(());
            }
            ClaimResult::Busy { .. } => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(EvidenceFlightError::Busy);
                }
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(1));
            }
            ClaimResult::Acquired(lease) => {
                let blob = store.put_scoped(access, evidence)?;
                if blob != evidence_digest {
                    return Err(EvidenceFlightError::Artifact(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "evidence blob digest mismatch",
                    )));
                }
                let entries = [evidence_entry(blob)];
                let tree_digest = store.put_tree(access, &entries)?;
                if store.get_tree_scoped(&tree_digest, access)? != entries {
                    return Err(EvidenceFlightError::Artifact(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "evidence tree read-back mismatch",
                    )));
                }
                if !ledger.publish(&lease, &tree_digest, store, access).await? {
                    return Err(EvidenceFlightError::NotAccepted);
                }
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::publish_verification_evidence;
    use crate::artifacts::{
        ArtifactStore,
        access::{
            ArtifactAccessScope, AuthorizedAccess, encode_signed_binding, signed_scope_payload,
        },
    };
    use ring::signature::KeyPair;
    use sqlx::{Row, postgres::PgPoolOptions};
    use std::{io, str::FromStr};
    use uuid::Uuid;

    const SEED: [u8; 32] = [7; 32];

    fn test_store(root: &std::path::Path) -> io::Result<ArtifactStore> {
        let public_key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&SEED)
            .map_err(|_| io::Error::other("invalid test signing seed"))?
            .public_key()
            .as_ref()
            .to_vec();
        ArtifactStore::initialize_with_trusted_caller_authority(root, &public_key)
    }

    fn test_access(
        store: &ArtifactStore,
        tenant: &str,
        resource: &str,
    ) -> Result<AuthorizedAccess, Box<dyn std::error::Error>> {
        let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&SEED)
            .map_err(|_| io::Error::other("invalid test signing seed"))?;
        let scope = ArtifactAccessScope::new(tenant, resource)?;
        let signature = private.sign(&signed_scope_payload(&scope));
        let envelope = encode_signed_binding(&scope, signature.as_ref())?;
        Ok(store.authorize_signed_binding(&envelope)?)
    }

    #[tokio::test]
    #[ignore = "requires disposable loopback SCARLETT_PG_TEST_URL"]
    async fn first_and_duplicate_publication_with_scoped_readback()
    -> Result<(), Box<dyn std::error::Error>> {
        let url = std::env::var("SCARLETT_PG_TEST_URL")?;
        let connect_options = sqlx::postgres::PgConnectOptions::from_str(&url)?;
        if !matches!(
            connect_options.get_host(),
            "127.0.0.1" | "localhost" | "::1"
        ) {
            return Err(io::Error::other(
                "SCARLETT_PG_TEST_URL must point to a disposable loopback PostgreSQL instance",
            )
            .into());
        }
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await?;
        let schema = format!("evidence_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(&admin)
            .await?;
        let options = sqlx::postgres::PgConnectOptions::from_str(&url)?
            .options([("search_path", schema.as_str())]);
        let pool = PgPoolOptions::new()
            .max_connections(3)
            .connect_with(options)
            .await?;
        let result = async {
            let directory = tempfile::tempdir()?;
            let store = test_store(directory.path())?;
            let access = test_access(&store, "tenant-a", "repository")?;
            let evidence = b"verified evidence";
            publish_verification_evidence(
                &pool,
                &store,
                &access,
                "worker-a",
                "tree-a",
                "base-a",
                "toolchain-a",
                1,
                "artifact-a",
                evidence,
            )
            .await?;
            publish_verification_evidence(
                &pool,
                &store,
                &access,
                "worker-b",
                "tree-a",
                "base-a",
                "toolchain-a",
                1,
                "artifact-a",
                evidence,
            )
            .await?;
            let rows =
                sqlx::query("SELECT generation, artifact_digest FROM scarlett_action_flights")
                    .fetch_all(&pool)
                    .await?;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].try_get::<i64, _>("generation")?, 1);
            let tree_digest = rows[0].try_get::<String, _>("artifact_digest")?;
            let digest = blake3::hash(evidence).to_hex().to_string();
            assert_eq!(store.get_scoped(&digest, &access)?, evidence);
            assert_eq!(
                store.get_tree_scoped(&tree_digest, &access)?,
                [super::evidence_entry(digest)]
            );
            let other = test_access(&store, "tenant-b", "repository")?;
            assert!(store.get_tree_scoped(&tree_digest, &other).is_err());
            Ok::<(), Box<dyn std::error::Error>>(())
        }
        .await;
        pool.close().await;
        let cleanup = sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
            .execute(&admin)
            .await;
        admin.close().await;
        match (result, cleanup) {
            (Ok(()), Ok(_)) => Ok(()),
            (Err(error), _) => Err(error),
            (Ok(()), Err(error)) => Err(error.into()),
        }
    }
}
