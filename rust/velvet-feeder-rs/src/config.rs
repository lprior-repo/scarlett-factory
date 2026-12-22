use std::env;
use std::fs;
use std::io::Read;
use std::ops::Deref;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use velvet_fleet_config::{
    parse_json, validate_config_path, FleetConfig as SharedFleetConfig, Lane as SharedLane,
    Publication as SharedPublication, ValidationOptions,
};

const CONFIG_LIMIT: u64 = velvet_fleet_config::MAX_CONFIG_BYTES;

pub(crate) type LaneConfig = SharedLane<usize, usize>;
pub(crate) type Publication = SharedPublication;

#[derive(Clone, Debug, Deserialize)]
#[serde(transparent)]
pub(crate) struct FleetConfig(SharedFleetConfig<usize, usize>);

impl Deref for FleetConfig {
    type Target = SharedFleetConfig<usize, usize>;

    fn deref(&self) -> &Self::Target { &self.0 }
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
        validate_config_path(path).map_err(anyhow::Error::from)?;
        let metadata = fs::symlink_metadata(path)
            .with_context(|| format!("could not read fleet config {}", path.display()))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            bail!("fleet config must be a regular, non-symlink file");
        }
        if metadata.len() > CONFIG_LIMIT {
            bail!("fleet config exceeds the 1 MiB limit");
        }
        let file = fs::File::open(path).context("could not read fleet config")?;
        let mut bytes = Vec::new();
        file.take(CONFIG_LIMIT + 1).read_to_end(&mut bytes)
            .context("could not read fleet config")?;
        if u64::try_from(bytes.len()).map_or(true, |size| size > CONFIG_LIMIT) {
            bail!("fleet config exceeds the 1 MiB limit");
        }
        let config = parse_json::<usize, usize>(&bytes, ValidationOptions::RUNTIME)
            .context("invalid fleet config JSON or validation")?;
        validate_path_identities(&config)?;
        Ok(Self(config))
    }

    pub fn validate(&self) -> Result<()> {
        self.0.validate(ValidationOptions::RUNTIME)?;
        validate_path_identities(&self.0)
    }
}

fn validate_path_identities(config: &SharedFleetConfig<usize, usize>) -> Result<()> {
    let mut checkouts = std::collections::HashSet::with_capacity(config.lanes.len());
    let mut states = std::collections::HashSet::with_capacity(config.lanes.len());
    let mut workspace_roots = std::collections::HashSet::with_capacity(config.lanes.len());
    let mut workspaces = Vec::with_capacity(config.lanes.len());
    for lane in &config.lanes {
        if !checkouts.insert(path_identity(&lane.checkout, false)?) {
            bail!("duplicate checkout path in fleet config");
        }
        if !states.insert(path_identity(&lane.state_file, true)?) {
            bail!("duplicate stateFile path in fleet config");
        }
        let workspace = path_identity(&lane.workspace_root, false)?;
        if !workspace_roots.insert(workspace.clone()) {
            bail!("duplicate workspaceRoot path in fleet config");
        }
        if workspaces.iter().any(|existing: &PathBuf| existing.starts_with(&workspace) || workspace.starts_with(existing)) {
            bail!("fleet workspace roots must not overlap");
        }
        workspaces.push(workspace);
    }
    Ok(())
}

fn path_identity(path: &Path, reject_symlink_destination: bool) -> Result<PathBuf> {
    if reject_symlink_destination
        && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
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
