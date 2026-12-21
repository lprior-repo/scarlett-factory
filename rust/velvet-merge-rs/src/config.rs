use std::collections::HashSet;
use std::env;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;

const MAX_CONFIG_BYTES: u64 = 1_048_576;
const MAX_LANES: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetConfig {
    active: bool,
    policy: Policy,
    lanes: Vec<Lane>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Policy {
    global_cap: u16,
    sol_low_auto_ratio: u16,
    budgets: Budgets,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Budgets {
    builds: u16,
    gpu_slots: u16,
    memory_bytes: u64,
    disk_bytes: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Lane {
    pub key: String,
    pub project_name: String,
    pub project_id: String,
    pub project_prefix: String,
    pub model_prefix: String,
    pub repo_id: String,
    pub owner_id: String,
    pub owner: String,
    pub actor: Option<String>,
    pub workspace_root: PathBuf,
    pub checkout: PathBuf,
    pub state_file: PathBuf,
    pub gpu_slots: u16,
    pub max_active: usize,
    pub max_parked: usize,
    pub pressure: Pressure,
    pub routes: Vec<Route>,
    pub publication: Option<Publication>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pressure {
    pub low_disk_bytes: u64,
    pub low_memory_bytes: u64,
    pub sample_interval_secs: u64,
    pub max_age_secs: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Route {
    pub role: String,
    pub provider: String,
    pub model: String,
    pub effort: Option<String>,
    pub resources: Resources,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Resources {
    pub builds: u16,
    pub gpu_slots: u16,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publication {
    pub target: String,
    pub base: String,
}

impl FleetConfig {
    pub async fn from_env() -> Result<Option<Self>> {
        let Some(path) = env::var_os("SCARLETT_FLEET_CONFIG") else {
            return Ok(None);
        };
        let path = PathBuf::from(path);
        let metadata = tokio::fs::metadata(&path)
            .await
            .with_context(|| format!("read fleet config metadata {}", path.display()))?;
        if metadata.len() > MAX_CONFIG_BYTES {
            return Err(anyhow!("fleet config exceeds {MAX_CONFIG_BYTES} bytes"));
        }
        let contents = tokio::fs::read(&path)
            .await
            .with_context(|| format!("read fleet config {}", path.display()))?;
        if u64::try_from(contents.len()).map_or(true, |size| size > MAX_CONFIG_BYTES) {
            return Err(anyhow!("fleet config exceeds {MAX_CONFIG_BYTES} bytes"));
        }
        let config: Self = serde_json::from_slice(&contents)
            .with_context(|| format!("decode fleet config {}", path.display()))?;
        config.validate()?;
        Ok(Some(config))
    }

    fn validate(&self) -> Result<()> {
        if !self.active {
            return Err(anyhow!("fleet config must set active=true"));
        }
        if !(1..=400).contains(&self.policy.global_cap)
            || !(self.policy.sol_low_auto_ratio == 20 || self.policy.sol_low_auto_ratio >= 99)
            || self.policy.budgets.builds == 0
            || self.policy.budgets.gpu_slots == 0
            || self.policy.budgets.memory_bytes == 0
            || self.policy.budgets.disk_bytes == 0
        {
            return Err(anyhow!("invalid fleet policy"));
        }
        if self.lanes.is_empty() || self.lanes.len() > MAX_LANES {
            return Err(anyhow!("fleet config has more than {MAX_LANES} lanes"));
        }
        let mut keys = HashSet::new();
        let mut project_ids = HashSet::new();
        let mut project_names = HashSet::new();
        let mut checkouts = HashSet::new();
        let mut worker_paths = HashSet::new();
        let mut workspaces = Vec::new();
        for lane in &self.lanes {
            for (name, value) in [
                ("key", lane.key.as_str()),
                ("projectName", lane.project_name.as_str()),
                ("projectId", lane.project_id.as_str()),
                ("projectPrefix", lane.project_prefix.as_str()),
                ("modelPrefix", lane.model_prefix.as_str()),
                ("repoId", lane.repo_id.as_str()),
                ("ownerId", lane.owner_id.as_str()),
                ("owner", lane.owner.as_str()),
            ] {
                if value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control) {
                    return Err(anyhow!("fleet lane {name} is empty or invalid"));
                }
            }
            let checkout = normalized_path(&lane.checkout)?;
            let state = normalized_path(&lane.state_file)?;
            let merge_state = normalized_path(&lane.state_file.with_extension("merge.json"))?;
            if merge_state == checkout || merge_state == lane.checkout {
                return Err(anyhow!("merge state path collides with a checkout"));
            }
            let workspace = normalized_path(&lane.workspace_root)?;
            if workspaces.iter().any(|existing: &PathBuf| {
                existing.starts_with(&workspace) || workspace.starts_with(existing)
            }) {
                return Err(anyhow!("fleet workspace roots must not overlap"));
            }
            workspaces.push(workspace);
            if !keys.insert(lane.key.as_str())
                || !project_ids.insert(lane.project_id.as_str())
                || !project_names.insert(lane.project_name.as_str())
                || !checkouts.insert(checkout.clone())
                || !worker_paths.insert(checkout)
                || !worker_paths.insert(state.clone())
                || !worker_paths.insert(merge_state)
            {
                return Err(anyhow!("fleet lanes must have unique key, projectId, checkout and stateFile"));
            }
            validate_lane(lane)?;

            if let Some(publication) = &lane.publication {
                validate_target(&publication.target).with_context(|| {
                    format!("invalid publication target in lane {}", lane.key)
                })?;
                validate_branch(&publication.base).with_context(|| {
                    format!("invalid publication base in lane {}", lane.key)
                })?;
            }
        }
        Ok(())
    }

    pub fn lanes(&self) -> &[Lane] {
        &self.lanes
    }
}

fn normalized_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(anyhow!("fleet paths must be absolute"));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::Prefix(_) => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(anyhow!("fleet path escapes its root"));
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}

fn validate_lane(lane: &Lane) -> Result<()> {
    if lane.gpu_slots == 0 || lane.max_active == 0 || lane.max_parked == 0
        || usize::from(lane.gpu_slots) > lane.max_active
    {
        return Err(anyhow!("invalid resource limits in fleet lane {}", lane.key));
    }
    if lane.routes.is_empty() || lane.routes.len() > 256 {
        return Err(anyhow!("invalid route count in fleet lane {}", lane.key));
    }
    if lane.pressure.sample_interval_secs == 0 || lane.pressure.max_age_secs == 0 {
        return Err(anyhow!("invalid pressure interval in fleet lane {}", lane.key));
    }
    let mut roles = HashSet::new();
    for route in &lane.routes {
        for (name, value) in [
            ("role", route.role.as_str()),
            ("provider", route.provider.as_str()),
            ("model", route.model.as_str()),
        ] {
            if value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
                return Err(anyhow!("invalid {name} in fleet lane {}", lane.key));
            }
        }
        if !roles.insert(route.role.as_str()) {
            return Err(anyhow!("duplicate route role in fleet lane {}", lane.key));
        }
    }
    Ok(())
}

fn validate_target(target: &str) -> Result<()> {
    let mut parts = target.split('/');
    let (Some(owner), Some(repository), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(anyhow!("target must be owner/repository"));
    };
    for part in [owner, repository] {
        if part.is_empty()
            || !part.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
            })
        {
            return Err(anyhow!("target contains an invalid repository component"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::FleetConfig;

    const VALID: &str = r#"{"active":true,"policy":{"globalCap":99,"solLowAutoRatio":99,"budgets":{"builds":99,"gpuSlots":99,"memoryBytes":1000000000,"diskBytes":1000000000}},"lanes":[{"key":"lane","projectName":"project","projectId":"project-id","projectPrefix":"p","modelPrefix":"m","repoId":"repo-id","ownerId":"owner-id","owner":"owner","workspaceRoot":"/tmp/work","checkout":"/tmp/checkout","stateFile":"/tmp/state.json","gpuSlots":1,"maxActive":8,"maxParked":8,"pressure":{"lowDiskBytes":1,"lowMemoryBytes":1,"sampleIntervalSecs":5,"maxAgeSecs":15},"routes":[{"role":"triage","provider":"ai-deals","model":"auto","resources":{"builds":1,"gpuSlots":1,"memoryBytes":1,"diskBytes":1}}],"publication":{"target":"owner/repo","base":"main"}}]}"#;

    #[test]
    fn accepts_canonical_active_config_and_preserves_route_roles() -> Result<(), Box<dyn std::error::Error>> {
        let config: FleetConfig = serde_json::from_str(VALID)?;
        config.validate()?;
        assert_eq!(config.lanes()[0].routes[0].role, "triage");
        Ok(())
    }

    #[test]
    fn rejects_inactive_and_unknown_configuration_fields() -> Result<(), Box<dyn std::error::Error>> {
        let inactive = VALID.replace("\"active\":true", "\"active\":false");
        let config: FleetConfig = serde_json::from_str(&inactive)?;
        assert!(config.validate().is_err());
        let unknown = VALID.replace("\"active\":true", "\"active\":true,\"unexpected\":1");
        assert!(serde_json::from_str::<FleetConfig>(&unknown).is_err());
        Ok(())
    }
}

fn validate_branch(branch: &str) -> Result<()> {
    if branch.is_empty()
        || branch.starts_with('-')
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.contains("..")
        || branch.contains("@{")
        || branch.ends_with('.')
        || branch.contains("//")
        || branch.bytes().any(|byte| {
            byte.is_ascii_control()
                || matches!(byte, b' ' | b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\')
        })
    {
        return Err(anyhow!("invalid git branch name"));
    }
    Ok(())
}
