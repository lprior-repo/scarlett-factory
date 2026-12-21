use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

const CONFIG_LIMIT: u64 = 1024 * 1024;
const MAX_LANES: usize = 64;
const MAX_ROUTES: usize = 256;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FleetConfig {
    pub active: bool,
    pub policy: Policy,
    pub lanes: Vec<LaneConfig>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Policy {
    pub global_cap: u16,
    pub sol_low_auto_ratio: u16,
    pub budgets: Resources,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct LaneConfig {
    pub key: String,
    pub project_id: String,
    pub project_name: String,
    pub project_prefix: String,
    pub model_prefix: String,
    pub repo_id: String,
    pub owner_id: String,
    pub owner: String,
    pub actor: Option<String>,
    pub workspace_root: PathBuf,
    pub checkout: PathBuf,
    pub state_file: PathBuf,
    pub gpu_slots: usize,
    pub max_active: usize,
    pub max_parked: usize,
    pub pressure: Pressure,
    pub routes: Vec<RouteConfig>,
    pub publication: Option<Publication>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Pressure {
    pub low_disk_bytes: u64,
    pub low_memory_bytes: u64,
    pub sample_interval_secs: u64,
    pub max_age_secs: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RouteConfig {
    pub role: String,
    pub provider: String,
    pub model: String,
    pub effort: Option<String>,
    pub resources: Resources,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Resources {
    pub builds: u16,
    pub gpu_slots: u16,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Publication {
    pub target: String,
    pub base: String,
}

impl FleetConfig {
    pub fn from_env() -> Result<Option<Self>> {
        let Ok(path) = env::var("SCARLETT_FLEET_CONFIG") else {
            return Ok(None);
        };
        if path.is_empty() {
            bail!("SCARLETT_FLEET_CONFIG must not be empty");
        }
        let config = Self::load(Path::new(&path))?;
        if !config.active {
            bail!("fleet config is inactive");
        }
        Ok(Some(config))
    }

    pub fn load(path: &Path) -> Result<Self> {
        let metadata = fs::metadata(path)
            .with_context(|| format!("could not read fleet config {}", path.display()))?;
        if metadata.len() > CONFIG_LIMIT {
            bail!("fleet config exceeds the 1 MiB limit");
        }
        let bytes = fs::read(path).context("could not read fleet config")?;
        if u64::try_from(bytes.len())? > CONFIG_LIMIT {
            bail!("fleet config exceeds the 1 MiB limit");
        }
        let config: Self = serde_json::from_slice(&bytes).context("invalid fleet config JSON")?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        if !self.active {
            bail!("fleet config is inactive");
        }
        if self.lanes.is_empty() || self.lanes.len() > MAX_LANES {
            bail!("fleet config must contain between 1 and 64 lanes");
        }
        if !(1..=400).contains(&self.policy.global_cap)
            || !(self.policy.sol_low_auto_ratio == 20 || self.policy.sol_low_auto_ratio >= 99)
        {
            bail!("invalid fleet global policy cap or ratio");
        }
        let mut keys = HashSet::with_capacity(self.lanes.len());
        let mut projects = HashSet::with_capacity(self.lanes.len());
        let mut project_names = HashSet::with_capacity(self.lanes.len());
        let mut checkouts = HashSet::with_capacity(self.lanes.len());
        let mut states = HashSet::with_capacity(self.lanes.len());
        let mut workspaces = HashSet::with_capacity(self.lanes.len());
        for lane in &self.lanes {
            for (field, value) in [
                ("key", lane.key.as_str()),
                ("projectId", lane.project_id.as_str()),
                ("projectName", lane.project_name.as_str()),
                ("projectPrefix", lane.project_prefix.as_str()),
                ("modelPrefix", lane.model_prefix.as_str()),
                ("repoId", lane.repo_id.as_str()),
                ("ownerId", lane.owner_id.as_str()),
                ("owner", lane.owner.as_str()),
            ] {
                validate_string(field, value)?;
            }
            if lane.actor.as_deref().is_some_and(|actor| actor.trim().is_empty()) {
                bail!("lane actor must not be empty");
            }
            if lane.gpu_slots == 0 || lane.max_active == 0 || lane.gpu_slots > lane.max_active {
                bail!("lane capacity requires 0 < gpuSlots <= maxActive");
            }
            validate_absolute_path("workspaceRoot", &lane.workspace_root)?;
            validate_absolute_path("checkout", &lane.checkout)?;
            validate_absolute_path("stateFile", &lane.state_file)?;
            if lane.pressure.sample_interval_secs == 0 || lane.pressure.max_age_secs == 0 {
                bail!("pressure sampleIntervalSecs and maxAgeSecs must be positive");
            }
            if lane.routes.is_empty() || lane.routes.len() > MAX_ROUTES {
                bail!("each lane must contain between 1 and 256 routes");
            }
            if !keys.insert(lane.key.as_str()) {
                bail!("duplicate lane key {}", lane.key);
            }
            if !projects.insert(lane.project_id.as_str()) {
                bail!("duplicate projectId {}", lane.project_id);
            }
            if !project_names.insert(lane.project_name.as_str()) {
                bail!("duplicate projectName {}", lane.project_name);
            }
            if !checkouts.insert(path_identity(&lane.checkout, false)?) {
                bail!("duplicate checkout path in fleet config");
            }
            if !states.insert(path_identity(&lane.state_file, true)?) {
                bail!("duplicate stateFile path in fleet config");
            }
            if !workspaces.insert(path_identity(&lane.workspace_root, false)?) {
                bail!("duplicate workspaceRoot path in fleet config");
            }
            validate_routes(lane)?;
            if let Some(publication) = &lane.publication {
                validate_publication(publication)?;
            }
        }
        Ok(())
    }

    pub fn route(&self, project_id: &str, role: &str) -> Option<&RouteConfig> {
        self.lanes
            .iter()
            .find(|lane| lane.project_id == project_id)?
            .routes
            .iter()
            .find(|route| route.role == role)
    }
}

fn validate_routes(lane: &LaneConfig) -> Result<()> {
    let mut roles = HashSet::with_capacity(lane.routes.len());
    for route in &lane.routes {
        validate_string("route role", &route.role)?;
        validate_string("route provider", &route.provider)?;
        validate_string("route model", &route.model)?;
        if route.effort.as_deref().is_some_and(|effort| effort.trim().is_empty()) {
            bail!("route effort must not be empty");
        }
        if !roles.insert(route.role.as_str()) {
            bail!("duplicate route role {} in lane {}", route.role, lane.key);
        }
    }
    Ok(())
}

fn validate_string(field: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control) {
        bail!("invalid {field}");
    }
    Ok(())
}

fn validate_publication(publication: &Publication) -> Result<()> {
    let mut parts = publication.target.split('/');
    let owner = parts.next().unwrap_or_default();
    let repo = parts.next().unwrap_or_default();
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        bail!("publication target must be canonical owner/repo");
    }
    validate_string("publication target", &publication.target)?;
    validate_string("publication base", &publication.base)
}

fn validate_absolute_path(field: &str, path: &Path) -> Result<()> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        bail!("lane {field} must be an absolute normalized path");
    }
    Ok(())
}

fn path_identity(path: &Path, reject_symlink_destination: bool) -> Result<PathBuf> {
    if reject_symlink_destination && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        bail!("lane stateFile must not be a symlink");
    }
    if let Ok(canonical) = fs::canonicalize(path) {
        return Ok(canonical);
    }
    let parent = path.parent().context("lane path has no parent")?;
    let name = path.file_name().context("lane path has no filename")?;
    let mut ancestor = parent;
    let mut missing = Vec::new();
    while !ancestor.exists() {
        let Some(component) = ancestor.file_name() else {
            bail!("could not resolve lane path {}", path.display());
        };
        missing.push(component.to_os_string());
        let Some(next) = ancestor.parent() else {
            bail!("could not resolve lane path {}", path.display());
        };
        ancestor = next;
    }
    let mut identity = fs::canonicalize(ancestor)
        .with_context(|| format!("could not resolve lane path {}", path.display()))?;
    for component in missing.into_iter().rev() {
        identity.push(component);
    }
    identity.push(name);
    Ok(identity)
}

#[cfg(test)]
mod path_identity_tests {
    use super::path_identity;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn canonical_parent_collapses_symlink_aliases_and_rejects_symlink_state_file() -> Result<(), Box<dyn std::error::Error>> {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root = std::env::temp_dir().join(format!("fleet-config-path-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&root)?;
        let real = root.join("real");
        let alias = root.join("alias");
        fs::create_dir_all(&real)?;
        std::os::unix::fs::symlink(&real, &alias)?;
        let actual = real.join("state.json");
        let aliased = alias.join("state.json");
        assert_eq!(path_identity(&actual, true)?, path_identity(&aliased, true)?);
        fs::write(&actual, b"state")?;
        let file_alias = root.join("state-link.json");
        std::os::unix::fs::symlink(&actual, &file_alias)?;
        assert!(path_identity(&file_alias, true).is_err());
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
