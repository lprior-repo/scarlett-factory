#[path = "worker_stage/transport.rs"]
mod transport;

use std::{
    env,
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use tempfile::NamedTempFile;

const ARGUMENT_COUNT: usize = 11;
const MAX_GRANT_BYTES: usize = 1_048_576;
const MAX_ARTIFACT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Grant {
    worker_id: String,
    work_id: String,
    repo_id: String,
    reservation_id: String,
    generation: i64,
    artifacts: Vec<String>,
    lease_expires_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    worker_id: String,
    work_id: String,
    repo_id: String,
    reservation_id: String,
    generation: i64,
}

impl Identity {
    fn from_arguments(args: &[String]) -> Result<Self> {
        let generation = args[8]
            .parse::<i64>()
            .context("parsing GENERATION as a positive integer")?;
        ensure!(generation > 0, "GENERATION must be positive");
        let identity = Self {
            worker_id: args[4].clone(),
            work_id: args[5].clone(),
            repo_id: args[6].clone(),
            reservation_id: args[7].clone(),
            generation,
        };
        ensure!(
            [
                &identity.worker_id,
                &identity.work_id,
                &identity.repo_id,
                &identity.reservation_id
            ]
            .iter()
            .all(|value| !value.is_empty()
                && value.len() <= 256
                && !value.bytes().any(|byte| byte.is_ascii_control())),
            "worker reservation identity contains an invalid identifier"
        );
        Ok(identity)
    }

    fn authorize(&self, grant: &Grant, digest: &str) -> Result<()> {
        ensure!(
            grant.worker_id == self.worker_id
                && grant.work_id == self.work_id
                && grant.repo_id == self.repo_id
                && grant.reservation_id == self.reservation_id
                && grant.generation == self.generation,
            "gateway grant does not match the requested worker reservation"
        );
        ensure!(
            grant.artifacts.iter().any(|artifact| artifact == digest),
            "requested artifact is not included in the gateway grant"
        );
        ensure!(
            grant.lease_expires_at_ms > now_millis()?,
            "gateway grant has expired"
        );
        Ok(())
    }
}

struct StagedArtifact {
    temporary: NamedTempFile,
}

impl StagedArtifact {
    fn prepare(
        output: &Path,
        identity: &Identity,
        grant: &Grant,
        digest: &str,
        bytes: &[u8],
    ) -> Result<Self> {
        identity.authorize(grant, digest)?;
        ensure!(
            bytes.len() <= MAX_ARTIFACT_BYTES,
            "artifact exceeds the size limit"
        );
        ensure!(
            blake3::hash(bytes).to_hex().as_str() == digest,
            "artifact content does not match its BLAKE3 digest"
        );
        let parent = output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temporary = NamedTempFile::new_in(parent)
            .with_context(|| format!("creating private staging file in {}", parent.display()))?;
        temporary
            .write_all(bytes)
            .context("writing staged artifact")?;
        temporary
            .as_file()
            .sync_all()
            .context("syncing staged artifact")?;
        Ok(Self { temporary })
    }

    fn persist(
        self,
        output: &Path,
        identity: &Identity,
        grant: &Grant,
        digest: &str,
    ) -> Result<()> {
        identity.authorize(grant, digest)?;
        self.temporary
            .persist_noclobber(output)
            .map(|_| ())
            .with_context(|| format!("publishing artifact without replacing {}", output.display()))
    }
}

fn now_millis() -> Result<i64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before the Unix epoch")?;
    i64::try_from(elapsed.as_millis())
        .context("system clock milliseconds exceed the supported range")
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn parse_grant(bytes: &[u8]) -> Result<Grant> {
    ensure!(
        bytes.len() <= MAX_GRANT_BYTES,
        "gateway grant exceeds the size limit"
    );
    serde_json::from_slice(bytes).context("parsing gateway grant")
}

fn required_argument(args: &[String], index: usize, name: &str) -> Result<String> {
    let value = args
        .get(index)
        .with_context(|| format!("missing {name}"))?
        .clone();
    ensure!(!value.is_empty(), "{name} must not be empty");
    Ok(value)
}

async fn run() -> Result<()> {
    let mut arguments = env::args_os().skip(1);
    let args = (0..ARGUMENT_COUNT)
        .map(|_| {
            arguments
                .next()
                .context("missing positional argument")?
                .into_string()
                .map_err(|_| anyhow::anyhow!("positional arguments must be valid UTF-8"))
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        arguments.next().is_none(),
        "expected exactly {ARGUMENT_COUNT} positional arguments"
    );
    let origin = required_argument(&args, 0, "GATEWAY_HTTPS_ORIGIN")?;
    let ca = PathBuf::from(required_argument(&args, 1, "CA_PEM")?);
    let cert = PathBuf::from(required_argument(&args, 2, "CERT_PEM")?);
    let key = PathBuf::from(required_argument(&args, 3, "KEY_PEM")?);
    let identity = Identity::from_arguments(&args)?;
    let digest = required_argument(&args, 9, "DIGEST")?;
    ensure!(
        valid_digest(&digest),
        "DIGEST must be a lowercase BLAKE3 hex digest"
    );
    let output = PathBuf::from(required_argument(&args, 10, "OUTPUT_FILE")?);
    let client = transport::Client::new(&origin, &ca, &cert, &key)
        .context("creating authenticated gateway client")?;
    let initial = parse_grant(
        &client
            .request(hyper::Method::GET, "/v1/grant", None, MAX_GRANT_BYTES)
            .await
            .context("requesting initial worker grant")?,
    )?;
    identity.authorize(&initial, &digest)?;
    let artifact_path = format!("/v1/artifacts/{digest}");
    let bytes = client
        .request(hyper::Method::GET, &artifact_path, None, MAX_ARTIFACT_BYTES)
        .await
        .context("requesting artifact")?;
    let staged = StagedArtifact::prepare(&output, &identity, &initial, &digest, &bytes)?;
    let current = parse_grant(
        &client
            .request(hyper::Method::GET, "/v1/grant", None, MAX_GRANT_BYTES)
            .await
            .context("rechecking worker grant before publishing")?,
    )?;
    staged.persist(&output, &identity, &current, &digest)
}

#[tokio::main]
async fn main() -> Result<()> {
    let result = run().await;
    scarlett_runtime::background::drain(std::time::Duration::from_secs(2)).await?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> Identity {
        Identity {
            worker_id: "worker-1".to_owned(),
            work_id: "work-1".to_owned(),
            repo_id: "repo-1".to_owned(),
            reservation_id: "reservation-1".to_owned(),
            generation: 4,
        }
    }

    fn grant() -> Grant {
        Grant {
            worker_id: "worker-1".to_owned(),
            work_id: "work-1".to_owned(),
            repo_id: "repo-1".to_owned(),
            reservation_id: "reservation-1".to_owned(),
            generation: 4,
            artifacts: vec![blake3::hash(b"verified payload").to_hex().to_string()],
            lease_expires_at_ms: now_millis().expect("clock") + 60_000,
        }
    }

    #[test]
    fn refuses_identity_and_artifact_membership_mismatches() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output = directory.path().join("artifact");
        let content = b"verified payload";
        let digest = blake3::hash(content).to_hex().to_string();
        for change in 0..5 {
            let mut changed = grant();
            match change {
                0 => changed.worker_id = "other-worker".to_owned(),
                1 => changed.work_id = "other-work".to_owned(),
                2 => changed.repo_id = "other-repo".to_owned(),
                3 => changed.reservation_id = "other-reservation".to_owned(),
                _ => changed.generation += 1,
            }
            assert!(
                StagedArtifact::prepare(&output, &identity(), &changed, &digest, content).is_err()
            );
            assert!(!output.exists());
        }
        let mut unlisted = grant();
        unlisted.artifacts.clear();
        assert!(
            StagedArtifact::prepare(&output, &identity(), &unlisted, &digest, content).is_err()
        );
        assert!(!output.exists());
    }

    #[test]
    fn expired_or_changed_live_fence_leaves_no_output() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output = directory.path().join("artifact");
        let content = b"verified payload";
        let digest = blake3::hash(content).to_hex().to_string();
        let staged = StagedArtifact::prepare(&output, &identity(), &grant(), &digest, content)
            .expect("stage artifact");
        let mut changed = grant();
        changed.reservation_id = "new-reservation".to_owned();
        assert!(
            staged
                .persist(&output, &identity(), &changed, &digest)
                .is_err()
        );
        assert!(!output.exists());

        let staged = StagedArtifact::prepare(&output, &identity(), &grant(), &digest, content)
            .expect("stage artifact");
        let mut expired = grant();
        expired.lease_expires_at_ms = 0;
        assert!(
            staged
                .persist(&output, &identity(), &expired, &digest)
                .is_err()
        );
        assert!(!output.exists());
    }

    #[test]
    fn integrity_failure_leaves_no_output() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output = directory.path().join("artifact");
        let digest = blake3::hash(b"different payload").to_hex().to_string();
        let result =
            StagedArtifact::prepare(&output, &identity(), &grant(), &digest, b"verified payload");
        assert!(result.is_err());
        assert!(!output.exists());
    }

    #[test]
    fn staged_bytes_are_private_until_final_grant_check_and_publish() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output = directory.path().join("artifact");
        let content = b"verified payload";
        let digest = blake3::hash(content).to_hex().to_string();
        let staged = StagedArtifact::prepare(&output, &identity(), &grant(), &digest, content)
            .expect("stage artifact");

        assert!(!output.exists());
        assert_eq!(
            std::fs::read(staged.temporary.path()).expect("read private staged bytes"),
            content
        );

        staged
            .persist(&output, &identity(), &grant(), &digest)
            .expect("publish after final grant check");
        assert_eq!(
            std::fs::read(&output).expect("read published artifact"),
            content
        );
    }

    #[test]
    fn publication_is_no_clobber() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let output = directory.path().join("artifact");
        std::fs::write(&output, b"original").expect("create existing output");
        let content = b"verified payload";
        let digest = blake3::hash(content).to_hex().to_string();
        let staged = StagedArtifact::prepare(&output, &identity(), &grant(), &digest, content)
            .expect("stage artifact");
        assert!(
            staged
                .persist(&output, &identity(), &grant(), &digest)
                .is_err()
        );
        assert_eq!(
            std::fs::read(output).expect("read existing output"),
            b"original"
        );
    }
}
