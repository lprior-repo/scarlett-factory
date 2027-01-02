mod admission;
mod checkout;
mod provenance;
mod resolve;
mod revision;

pub use admission::{AdmissionError, admit_prepared_in};
pub use provenance::{PinnedProvenance, WorkflowSourcePin, get_provenance, record_provenance_in};
pub use resolve::{
    AuthorizedRepository, MirrorSource, TrustedMirror, authorize_repository, trusted_mirror,
    trusted_mirror_for_pin,
};
pub(crate) use checkout::{checkpoint_local, checkpoint_with_identity, checkout_pinned, find_checkpoint, initialize_empty};
pub use revision::{
    GitSource, ResolvedRevision, RevisionRequest, pinned_provenance, resolve_revision_at,
};

use thiserror::Error;
use uuid::Uuid;

use super::uuid_to_ulid;

#[derive(Debug, Error)]
pub enum MaterializeError {
    #[error("run target is not a Git repository")]
    NotGit,
    #[error("repository `{0}` is not linked to this organization and project")]
    RepositoryNotLinked(String),
    #[error("trusted repository mapping is unavailable: {0}")]
    Mapping(String),
    #[error("no trusted repository mapping is configured: {0}")]
    NoMapping(String),
    #[error("repository clone URL is not configured for the authorized repository")]
    CloneUrlUnavailable,
    #[error("invalid Git {field} `{value}`")]
    Invalid { field: &'static str, value: String },
    #[error("Git revision `{0}` does not identify an available commit")]
    RevisionNotFound(String),
    #[error("requested commit `{requested}` resolved to `{resolved}`")]
    PinMismatch { requested: String, resolved: String },
    #[error("Git operation failed: {0}")]
    Git(String),
    #[error("Git operation failed: {operation}: {source}")]
    Io {
        operation: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error("run workspace destination is invalid: {0}")]
    Destination(String),
    #[error("workflow source is invalid: {0}")]
    Workflow(String),
    #[error("stored run target is invalid")]
    StoredTarget,
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("materializer worker failed")]
    Worker,
    #[error("repository credentials are unavailable")]
    CredentialsUnavailable,
    #[error(transparent)]
    Version(#[from] crate::api_runs::versions::VersionError),
    #[error(transparent)]
    Definition(#[from] crate::api_runs::definitions::DefinitionError),
}

#[must_use]
pub fn run_branch(run_id: Uuid) -> String {
    format!("scarlett/run-{}", uuid_to_ulid(run_id))
}

pub(crate) fn invalid(field: &'static str, value: &str) -> MaterializeError {
    MaterializeError::Invalid {
        field,
        value: value.chars().take(256).collect(),
    }
}

pub(crate) fn normalize_sha(value: &str) -> String {
    value.to_ascii_lowercase()
}

pub(crate) fn validate_sha(value: &str) -> Result<(), MaterializeError> {
    if matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(invalid("SHA", value))
    }
}

pub(crate) fn validate_ref(field: &'static str, value: &str) -> Result<(), MaterializeError> {
    let valid = !value.is_empty()
        && value.len() <= 255
        && !value.starts_with('/')
        && !value.ends_with('/')
        && !value.starts_with("refs/")
        && !value.contains("..")
        && !value.contains("@{")
        && !value.split('/').any(|part| part.ends_with(".lock"))
        && value
            .bytes()
            .all(|byte| byte > 0x20 && byte != 0x7f && !b" ~^:?*\\[]".contains(&byte));
    let components_valid = value
        .split('/')
        .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with('.'));
    if valid && components_valid && value != "@" {
        Ok(())
    } else {
        Err(invalid(field, value))
    }
}

#[cfg(test)]
#[path = "../git_materializer-tests.rs"]
mod tests;
