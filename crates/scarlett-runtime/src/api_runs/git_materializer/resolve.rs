use std::path::{Path, PathBuf};

use serde::Deserialize;
use sqlx::PgPool;

use super::super::definitions::RunTarget;
use super::super::{Scope, uuid_to_ulid};
use super::{MaterializeError, invalid};
use uuid::Uuid;

const MAX_REF_BYTES: usize = 255;
const MAX_MAPPING_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthorizedRepository {
    pub link_id: String,
    pub slug: String,
    pub default_branch: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GitRevision {
    pub branch: String,
    pub tag: Option<String>,
    pub sha: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PinnedProvenance {
    pub repository: String,
    pub base_branch: String,
    pub base_commit: String,
    pub run_branch: String,
    pub workflow_source: Option<PinnedWorkflow>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PinnedWorkflow {
    pub repository: String,
    pub base_branch: String,
    pub resolved_sha: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedTarget {
    pub repository: String,
    pub base_branch: String,
    pub base_commit: String,
    pub run_branch: String,
}

impl GitRevision {
    pub fn from_target(target: &RunTarget) -> Result<(String, Self), MaterializeError> {
        let RunTarget::Git {
            repo,
            branch,
            tag,
            sha,
        } = target
        else {
            return Err(MaterializeError::NotGit);
        };
        target
            .validate()
            .map_err(|_| MaterializeError::StoredTarget)?;
        validate_ref("branch", branch)?;
        if let Some(tag) = tag {
            validate_ref("tag", tag)?;
        }
        if let Some(sha) = sha {
            validate_sha(sha)?;
        }
        Ok((
            repo.clone(),
            Self {
                branch: branch.clone(),
                tag: tag.clone(),
                sha: sha.clone(),
            },
        ))
    }
}

pub async fn authorize_repository(
    pool: &PgPool,
    scope: &Scope,
    repository: &str,
) -> Result<AuthorizedRepository, MaterializeError> {
    validate_slug(repository)?;
    let row = sqlx::query_as::<_, (String, String, String)>(
        "SELECT r.id::text, sr.slug, COALESCE(r.branch, sr.default_branch)
         FROM factory_project_repositories r
         JOIN factory_project_source_control_connections c
           ON c.id::text = r.connection_id
         JOIN factory_projects p
           ON p.id::text = c.factory_project_id AND p.org_id = $1
         JOIN source_control_repositories sr
           ON sr.id::text = r.repository_id
          AND sr.installation_id = c.installation_id
         WHERE p.id::text = $2 AND sr.slug = $3
         ORDER BY r.position, r.created_at
         LIMIT 2",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(repository)
    .fetch_all(pool)
    .await?;
    let mut rows = row.into_iter();
    let Some((link_id, slug, default_branch)) = rows.next() else {
        return Err(MaterializeError::RepositoryNotLinked(repository.to_owned()));
    };
    if rows.next().is_some() {
        return Err(MaterializeError::Mapping(format!(
            "repository `{repository}` has multiple authorized project links"
        )));
    }
    validate_ref("default branch", &default_branch)?;
    Ok(AuthorizedRepository {
        link_id,
        slug,
        default_branch,
    })
}

#[must_use]
pub fn run_branch(run_id: Uuid) -> String {
    format!("scarlett/run-{}", uuid_to_ulid(run_id))
}

impl PinnedProvenance {
    #[must_use]
    pub fn verified_target(&self) -> VerifiedTarget {
        VerifiedTarget {
            repository: self.repository.clone(),
            base_branch: self.base_branch.clone(),
            base_commit: self.base_commit.clone(),
            run_branch: self.run_branch.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TrustedSource {
    pub mirror: Option<PathBuf>,
    pub remote_url: String,
    pub token_env: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    org_id: String,
    factory_project_id: String,
    #[serde(default)]
    project_repository_id: Option<String>,
    mirror_path: Option<PathBuf>,
    remote_url: Option<String>,
    #[serde(default)]
    token_env: Option<String>,
    revision: String,
    #[serde(default)]
    publish_branch: Option<String>,
    #[serde(default)]
    toolchain: Option<serde_json::Value>,
    #[serde(default)]
    unattended: bool,
}

pub(crate) fn trusted_source(
    scope: &Scope,
    repository: &AuthorizedRepository,
) -> Result<TrustedSource, MaterializeError> {
    let path = std::env::var_os("SCARLETT_LOCAL_REPOSITORY_MAP")
        .map(PathBuf::from)
        .ok_or_else(|| {
            MaterializeError::Mapping("SCARLETT_LOCAL_REPOSITORY_MAP is required".to_owned())
        })?;
    let source = load_mapping(&path, scope, repository)?;
    let remote_url = source
        .remote_url
        .ok_or(MaterializeError::CloneUrlUnavailable)?;
    validate_remote_url(&remote_url)?;
    if let Some(mirror) = &source.mirror_path
        && (!mirror.is_absolute() || !mirror.is_dir())
    {
        return Err(MaterializeError::Mapping(
            "trusted mirror must be an existing absolute directory".to_owned(),
        ));
    }
    if let Some(name) = &source.token_env {
        validate_token_env(name)?;
    }
    validate_sha(&source.revision)?;
    Ok(TrustedSource {
        mirror: source.mirror_path,
        remote_url,
        token_env: source.token_env,
    })
}

fn load_mapping(
    path: &Path,
    scope: &Scope,
    repository: &AuthorizedRepository,
) -> Result<Mapping, MaterializeError> {
    if !path.is_absolute() {
        return Err(MaterializeError::Mapping(
            "SCARLETT_LOCAL_REPOSITORY_MAP must be absolute".to_owned(),
        ));
    }
    let metadata = std::fs::metadata(path).map_err(|error| {
        MaterializeError::Mapping(format!("repository map metadata failed: {error}"))
    })?;
    if metadata.len() > MAX_MAPPING_BYTES as u64 {
        return Err(MaterializeError::Mapping(
            "repository map exceeds the size limit".to_owned(),
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| {
        MaterializeError::Mapping(format!("repository map read failed: {error}"))
    })?;
    let mappings: Vec<Mapping> = serde_json::from_slice(&bytes)
        .map_err(|error| MaterializeError::Mapping(format!("invalid repository map: {error}")))?;
    let mut matches = mappings.into_iter().filter(|mapping| {
        mapping.org_id == scope.org()
            && mapping.factory_project_id == scope.project()
            && mapping.project_repository_id.as_deref() == Some(repository.link_id.as_str())
    });
    let mapping = matches.next().ok_or_else(|| {
        MaterializeError::Mapping(format!(
            "no trusted mapping for repository `{}`",
            repository.slug
        ))
    })?;
    if matches.next().is_some() {
        return Err(MaterializeError::Mapping(
            "duplicate trusted mappings for one repository".to_owned(),
        ));
    }
    if mapping.mirror_path.is_none() && mapping.remote_url.is_none() {
        return Err(MaterializeError::Mapping(
            "trusted mapping has neither mirror nor remote URL".to_owned(),
        ));
    }
    Ok(mapping)
}

fn validate_slug(repository: &str) -> Result<(), MaterializeError> {
    let mut parts = repository.split('/');
    let valid = parts.next().is_some_and(|owner| {
        !owner.is_empty()
            && owner
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    }) && parts.next().is_some_and(|name| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    }) && parts.next().is_none();
    if valid {
        Ok(())
    } else {
        Err(invalid("repository", repository))
    }
}

pub(crate) fn validate_ref(field: &'static str, value: &str) -> Result<(), MaterializeError> {
    let valid = !value.is_empty()
        && value.len() <= MAX_REF_BYTES
        && !value.starts_with('/')
        && !value.ends_with('/')
        && !value.starts_with("refs/")
        && !value.contains("..")
        && !value.contains("@{")
        && !value.split('/').any(|part| part.ends_with(".lock"))
        && value.bytes().all(|byte| {
            byte > 0x20 && byte != 0x7f && !b" ~^:?*\\[]".contains(&byte)
        });
    let components_valid = value.split('/').all(|part| {
        !part.is_empty() && !part.starts_with('.') && !part.ends_with('.')
    });
    if valid && components_valid && value != "@" {
        Ok(())
    } else {
        Err(invalid(field, value))
    }
}

pub(crate) fn validate_sha(value: &str) -> Result<(), MaterializeError> {
    if matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(invalid("SHA", value))
    }
}

pub(crate) fn normalize_sha(value: &str) -> String {
    value.to_ascii_lowercase()
}

fn validate_remote_url(value: &str) -> Result<(), MaterializeError> {
    let url = url::Url::parse(value).map_err(|_| invalid("clone URL", value))?;
    let host = url.host_str().unwrap_or_default();
    let valid = url.as_str() == value
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && (url.scheme() == "https"
            || (url.scheme() == "http" && host == "127.0.0.1" && url.port().is_some()));
    if valid {
        Ok(())
    } else {
        Err(invalid("clone URL", value))
    }
}

fn validate_token_env(name: &str) -> Result<(), MaterializeError> {
    let valid = name.strip_prefix("SCARLETT_GIT_").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix != "CA_FILE"
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    });
    if valid {
        Ok(())
    } else {
        Err(invalid("credential variable", name))
    }
}
