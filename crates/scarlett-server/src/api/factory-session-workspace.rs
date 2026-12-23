use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use scarlett_runtime::session_runtime::workspace_registration::{
    PublishError, SnapshotPolicy, WorkspaceBinding,
};
use serde::{Deserialize, Deserializer};
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::factory_turn_checkout::{materialize_local_snapshot, validate_revision};
use super::{ProjectReads, native_json};

const MAP_NAME: &str = "SCARLETT_SESSION_WORKSPACE_MAP";
const MAP_LIMIT: u32 = 256 * 1024;
const MAX_ENTRIES: usize = 256;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Mapping {
    session_id: String,
    #[serde(deserialize_with = "uuid_field")]
    session_row_id: Uuid,
    org_id: String,
    owner_id: String,
    #[serde(deserialize_with = "uuid_field")]
    factory_project_id: Uuid,
    #[serde(deserialize_with = "uuid_field")]
    project_repository_id: Uuid,
    #[serde(deserialize_with = "uuid_field")]
    repository_id: Uuid,
    repository_slug: String,
    mirror_path: PathBuf,
    revision: String,
    #[serde(default)]
    writable: bool,
}

fn uuid_field<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Uuid, D::Error> {
    let value = String::deserialize(deserializer)?;
    value.parse().map_err(serde::de::Error::custom)
}

pub(crate) struct Mappings(Vec<Mapping>);

impl Mappings {
    pub(crate) fn load(path: &Path) -> Result<Self, String> {
        Self::load_with_policy(
            path,
            crate::launch_root::native_only(),
            crate::launch_environment::var("SCARLETT_PARITY_WORKSPACE_WRITES").as_deref(),
        )
    }

    pub(crate) fn load_with_policy(
        path: &Path,
        native: bool,
        writes: Option<&str>,
    ) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err(format!(
                "{MAP_NAME} must name an absolute operator-controlled file"
            ));
        }
        let flags =
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::CLOEXEC;
        let file = rustix::fs::open(path, flags, rustix::fs::Mode::empty())
            .map(File::from)
            .map_err(|err| format!("Cannot open {MAP_NAME}: {err}"))?;
        if !file.metadata().map_err(|err| err.to_string())?.is_file() {
            return Err(format!("{MAP_NAME} must be a regular file"));
        }
        let mut bytes = Vec::new();
        file.take(u64::from(MAP_LIMIT) + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| format!("Cannot read {MAP_NAME}: {err}"))?;
        if u32::try_from(bytes.len()).map_or(true, |len| len > MAP_LIMIT) {
            return Err(format!("{MAP_NAME} exceeds 256 KiB"));
        }
        let mut rows: Vec<Mapping> =
            serde_json::from_slice(&bytes).map_err(|err| format!("Invalid {MAP_NAME}: {err}"))?;
        if rows.len() > MAX_ENTRIES {
            return Err(format!("{MAP_NAME} exceeds {MAX_ENTRIES} entries"));
        }
        let mut seen = HashSet::new();
        for row in &mut rows {
            row.writable &= native && writes == Some("yes");
            if !row.mirror_path.is_absolute() {
                return Err(format!("{MAP_NAME} requires absolute local mirror paths"));
            }
            validate_revision(&row.revision).map_err(|err| format!("{MAP_NAME}: {err}"))?;
            if !seen.insert(row.session_row_id) {
                return Err(format!("{MAP_NAME} contains a duplicate session row"));
            }
        }
        Ok(Self(rows))
    }

    pub(super) fn find(
        &self,
        session: &str,
        row: &str,
        org: &str,
        owner: &str,
        project: &str,
        link: &str,
    ) -> Option<&Mapping> {
        let row = Uuid::parse_str(row).ok()?;
        let project = Uuid::parse_str(project).ok()?;
        let link = Uuid::parse_str(link).ok()?;
        self.0.iter().find(|entry| {
            entry.session_id == session
                && entry.session_row_id == row
                && entry.org_id == org
                && entry.owner_id == owner
                && entry.factory_project_id == project
                && entry.project_repository_id == link
        })
    }
}

pub(super) fn registered_scope(binding: &WorkspaceBinding, user: &str) -> serde_json::Value {
    json!({"binding":binding.key(),"repository":binding.repository_id.to_string(),
        "revision":binding.pinned_revision,"principal":user})
}

impl Mapping {
    pub(super) fn resume_scope(&self) -> serde_json::Value {
        registered_scope(&self.binding(), &self.owner_id)
    }

    fn binding(&self) -> WorkspaceBinding {
        WorkspaceBinding {
            row_id: self.session_row_id,
            link_id: self.project_repository_id,
            project_id: self.factory_project_id,
            repository_id: self.repository_id,
            repository_slug: self.repository_slug.clone(),
            org_id: self.org_id.clone(),
            owner_id: self.owner_id.clone(),
            pinned_revision: Some(self.revision.clone()),
        }
    }

    fn snapshot_scope(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"scarlett-session-workspace-v1\0");
        for id in [
            self.session_row_id,
            self.factory_project_id,
            self.project_repository_id,
            self.repository_id,
        ] {
            hash.update(id.as_bytes());
        }
        for field in [
            self.session_id.as_bytes(),
            self.org_id.as_bytes(),
            self.owner_id.as_bytes(),
            self.repository_slug.as_bytes(),
            self.mirror_path.as_os_str().as_encoded_bytes(),
            self.revision.as_bytes(),
        ] {
            hash.update((field.len() as u64).to_be_bytes());
            hash.update(field);
        }
        hash.finalize().into()
    }

    pub(super) async fn materialize(
        &self,
        storage: &ProjectReads,
        session: &str,
    ) -> Result<(), PublishError> {
        let binding = self.binding();
        let mirror = self.mirror_path.clone();
        let revision = self.revision.clone();
        let scope = self.snapshot_scope();
        let policy = if self.writable {
            SnapshotPolicy::Editable(scope)
        } else {
            SnapshotPolicy::Pinned(scope)
        };
        storage
            .sessions
            .materialize_checkout(
                &storage.pool,
                storage.integrations,
                session,
                binding,
                policy,
                move |target, lock| materialize_local_snapshot(target, &mirror, &revision, lock),
            )
            .await
    }
}

pub(super) fn failed(headers: &HeaderMap, error: &PublishError) -> Response {
    tracing::warn!(%error, "local session workspace start refused");
    let (status, message) = match error {
        PublishError::WrongScope => (
            StatusCode::CONFLICT,
            "Session workspace scope is no longer available",
        ),
        PublishError::Unsupported => (
            StatusCode::CONFLICT,
            "Session workspace requires one repository and no setup, teardown or active template",
        ),
        PublishError::Busy | PublishError::Limit | PublishError::Storage(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Session workspace admission is unavailable",
        ),
        PublishError::Unavailable | PublishError::Filesystem(_) => (
            StatusCode::CONFLICT,
            "Exclusive ownership of the session workspace is unavailable",
        ),
        PublishError::Materialization(_) | PublishError::Worker(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Pinned local session checkout could not be materialized",
        ),
    };
    native_json(status, json!({"error": message}), headers)
}
