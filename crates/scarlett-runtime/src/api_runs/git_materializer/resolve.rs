use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;
use sqlx::{PgPool, Row};

use super::super::Scope;
use super::provenance::{PinnedProvenance, validate_repository_url};
use super::{MaterializeError, invalid, validate_ref};

const MAP_ENV: &str = "SCARLETT_LOCAL_REPOSITORY_MAP";
const MAX_MAPPING_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LINKS: usize = 65;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthorizedRepository {
    pub link_id: String,
    pub slug: String,
    pub clone_url: Option<String>,
    pub default_branch: String,
}

#[derive(Clone, Debug)]
pub struct TrustedMirror {
    pub repository: AuthorizedRepository,
    pub mirror_path: Option<PathBuf>,
    pub remote_url: Option<String>,
    pub token_env: Option<String>,
    canonical_url: String,
}

impl TrustedMirror {
    pub(crate) fn new(
        repository: AuthorizedRepository,
        mirror_path: Option<PathBuf>,
        remote_url: Option<String>,
        token_env: Option<String>,
        canonical_url: String,
    ) -> Result<Self, MaterializeError> {
        validate_repository_url(&canonical_url)?;
        Ok(Self {
            repository,
            mirror_path,
            remote_url,
            token_env,
            canonical_url,
        })
    }

    #[must_use]
    pub fn canonical_url(&self) -> &str {
        &self.canonical_url
    }

    pub fn source(&self) -> Result<MirrorSource<'_>, MaterializeError> {
        if let Some(path) = &self.mirror_path {
            return Ok(MirrorSource::Mirror(path));
        }
        let url = self
            .remote_url
            .as_deref()
            .ok_or(MaterializeError::CloneUrlUnavailable)?;
        Ok(MirrorSource::Remote(url))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MirrorSource<'a> {
    Mirror(&'a Path),
    Remote(&'a str),
}

#[derive(Debug, Deserialize)]
struct Mapping {
    org_id: String,
    factory_project_id: String,
    #[serde(default)]
    project_repository_id: Option<String>,
    #[serde(default)]
    mirror_path: Option<PathBuf>,
    #[serde(default)]
    remote_url: Option<String>,
    #[serde(default)]
    token_env: Option<String>,
}

pub async fn authorize_repository(
    pool: &PgPool,
    scope: &Scope,
    repository: &str,
) -> Result<AuthorizedRepository, MaterializeError> {
    validate_slug(repository)?;
    let links = load_authorized(pool, scope, Some(repository)).await?;
    let mut links = links.into_iter();
    let link = links
        .next()
        .ok_or_else(|| MaterializeError::RepositoryNotLinked(repository.to_owned()))?;
    if links.next().is_some() {
        return Err(MaterializeError::Mapping(format!(
            "repository `{repository}` has multiple authorized project links"
        )));
    }
    Ok(link)
}

pub async fn trusted_mirror(
    pool: &PgPool,
    scope: &Scope,
    repository: &str,
) -> Result<TrustedMirror, MaterializeError> {
    let repository = authorize_repository(pool, scope, repository).await?;
    mirror_for(&repository, scope).await
}

pub async fn trusted_mirror_for_pin(
    pool: &PgPool,
    scope: &Scope,
    pin: &PinnedProvenance,
) -> Result<TrustedMirror, MaterializeError> {
    validate_repository_url(&pin.repository)?;
    let links = load_authorized(pool, scope, None).await?;
    let mut matched = None;
    for link in links {
        let mirror = match mirror_for(&link, scope).await {
            Ok(mirror) => mirror,
            Err(MaterializeError::NoMapping(_)) => continue,
            Err(error) => return Err(error),
        };
        if mirror.canonical_url() != pin.repository {
            continue;
        }
        if matched.is_some() {
            return Err(MaterializeError::Mapping(
                "multiple authorized repositories match the pinned provenance".to_owned(),
            ));
        }
        matched = Some(mirror);
    }
    matched.ok_or_else(|| {
        MaterializeError::Mapping(
            "no authorized project repository matches the pinned provenance".to_owned(),
        )
    })
}

async fn mirror_for(
    repository: &AuthorizedRepository,
    scope: &Scope,
) -> Result<TrustedMirror, MaterializeError> {
    let path = std::env::var_os(MAP_ENV)
        .map(PathBuf::from)
        .ok_or_else(|| MaterializeError::Mapping(format!("{MAP_ENV} is required")))?;
    let mapping = load_mapping(&path, scope, repository)?;
    if let Some(mirror) = &mapping.mirror_path
        && (!mirror.is_absolute() || !mirror.is_dir())
    {
        return Err(MaterializeError::Mapping(
            "trusted mirror must be an existing absolute directory".to_owned(),
        ));
    }
    if let Some(url) = &mapping.remote_url {
        validate_remote_url(url)?;
    }
    if mapping.mirror_path.is_none() && mapping.remote_url.is_none() {
        return Err(MaterializeError::Mapping(
            "trusted mapping has neither mirror nor remote URL".to_owned(),
        ));
    }
    if let Some(name) = &mapping.token_env {
        validate_token_env(name)?;
        if mapping.remote_url.is_none() {
            return Err(MaterializeError::Mapping(
                "remote credentials require a configured remote URL".to_owned(),
            ));
        }
    }
    let canonical_url = mapping
        .remote_url
        .clone()
        .or_else(|| repository.clone_url.clone())
        .ok_or_else(|| {
            MaterializeError::Mapping(format!(
                "repository `{}` has no canonical clone URL",
                repository.slug
            ))
        })?;
    TrustedMirror::new(
        repository.clone(),
        mapping.mirror_path,
        mapping.remote_url,
        mapping.token_env,
        canonical_url,
    )
}

async fn load_authorized(
    pool: &PgPool,
    scope: &Scope,
    slug: Option<&str>,
) -> Result<Vec<AuthorizedRepository>, MaterializeError> {
    let rows = sqlx::query(
        "SELECT r.id::text AS link_id, sr.slug, COALESCE(r.branch, sr.default_branch) AS branch,
                sr.provider_metadata
         FROM factory_project_repositories r
         JOIN factory_project_source_control_connections c
           ON c.id::text = r.connection_id
         JOIN factory_projects p
           ON p.id::text = c.factory_project_id AND p.org_id = $1
         JOIN source_control_repositories sr
           ON sr.id::text = r.repository_id
          AND sr.installation_id = c.installation_id
         WHERE p.id::text = $2 AND ($3::text IS NULL OR sr.slug = $3)
         ORDER BY r.position, r.created_at
         LIMIT 65",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(slug)
    .fetch_all(pool)
    .await?;
    let mut links = Vec::new();
    for row in rows {
        let default_branch: String = row.try_get("branch")?;
        validate_ref("default branch", &default_branch)?;
        let metadata: Value = row.try_get("provider_metadata")?;
        let clone_url = metadata_clone_url(&metadata)
            .map(|url| -> Result<_, MaterializeError> {
                validate_repository_url(&url)?;
                Ok(url)
            })
            .transpose()?;
        links.push(AuthorizedRepository {
            link_id: row.try_get("link_id")?,
            slug: row.try_get("slug")?,
            clone_url,
            default_branch,
        });
        if links.len() > MAX_LINKS {
            return Err(MaterializeError::Mapping(
                "too many authorized project repositories".to_owned(),
            ));
        }
    }
    Ok(links)
}

fn metadata_clone_url(metadata: &Value) -> Option<String> {
    ["clone_url", "html_url", "url"]
        .into_iter()
        .find_map(|key| metadata.get(key).and_then(Value::as_str).map(str::to_owned))
}

fn load_mapping(
    path: &Path,
    scope: &Scope,
    repository: &AuthorizedRepository,
) -> Result<Mapping, MaterializeError> {
    if !path.is_absolute() {
        return Err(MaterializeError::Mapping(format!(
            "{MAP_ENV} must be absolute"
        )));
    }
    let metadata = std::fs::metadata(path).map_err(|error| {
        MaterializeError::Mapping(format!("repository map metadata failed: {error}"))
    })?;
    if !metadata.is_file() || metadata.len() > MAX_MAPPING_BYTES {
        return Err(MaterializeError::Mapping(
            "repository map must be a file within the size limit".to_owned(),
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
        MaterializeError::NoMapping(format!(
            "no trusted mapping for repository `{}`",
            repository.slug
        ))
    })?;
    if matches.next().is_some() {
        return Err(MaterializeError::Mapping(
            "duplicate trusted mappings for one repository".to_owned(),
        ));
    }
    Ok(mapping)
}

fn validate_slug(repository: &str) -> Result<(), MaterializeError> {
    let mut parts = repository.split('/');
    let component = |part: Option<&str>| {
        part.is_some_and(|part| {
            !part.is_empty()
                && part.len() <= 128
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        })
    };
    if component(parts.next()) && component(parts.next()) && parts.next().is_none() {
        Ok(())
    } else {
        Err(invalid("repository", repository))
    }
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
