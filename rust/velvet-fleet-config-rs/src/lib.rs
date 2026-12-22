use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;

pub const MAX_CONFIG_BYTES: u64 = 1_048_576;
pub const MAX_LANES: usize = 64;
pub const MAX_ROUTES_PER_LANE: usize = 256;
const MAX_STRING_LENGTH: usize = 512;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FleetConfig<G = u16, C = u16> {
    pub active: bool,
    pub policy: Policy,
    pub lanes: Vec<Lane<G, C>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Policy {
    pub global_cap: u16,
    pub sol_low_auto_ratio: u16,
    pub budgets: Resources,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Lane<G = u16, C = u16> {
    pub key: String,
    pub project_name: String,
    pub project_id: String,
    pub project_prefix: String,
    pub model_prefix: String,
    pub repo_id: String,
    pub owner_id: String,
    pub owner: String,
    #[serde(default)]
    pub actor: Option<String>,
    pub workspace_root: PathBuf,
    pub checkout: PathBuf,
    pub state_file: PathBuf,
    pub gpu_slots: G,
    pub max_active: C,
    pub max_parked: C,
    pub pressure: Pressure,
    pub routes: Vec<Route>,
    #[serde(default)]
    pub publication: Option<Publication>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pressure {
    pub low_disk_bytes: u64,
    pub low_memory_bytes: u64,
    pub sample_interval_secs: u64,
    pub max_age_secs: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Route {
    pub role: String,
    pub provider: String,
    pub model: String,
    #[serde(default, deserialize_with = "deserialize_effort")]
    pub effort: Option<String>,
    pub resources: Resources,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Resources {
    pub builds: u16,
    pub gpu_slots: u16,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publication {
    pub target: String,
    pub base: String,
    /// Merge only approvals that identify a reviewer other than the author.
    #[serde(default, rename = "requireReviewerIdentity")]
    pub require_reviewer_identity: bool,
    /// Merge only heads whose tree carries a receipt from the independent verifier.
    #[serde(default, rename = "requireSignedReceipt")]
    pub require_signed_receipt: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValidationOptions {
    pub require_active: bool,
    pub strict_merge_paths: bool,
}

impl ValidationOptions {
    pub const RUNTIME: Self = Self { require_active: true, strict_merge_paths: false };
    pub const MERGE: Self = Self { require_active: true, strict_merge_paths: true };
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("fleet config must explicitly set active to true")]
    Inactive,
    #[error("fleet config must contain between 1 and 64 lanes")]
    LaneCount,
    #[error("fleet lane must contain between 1 and 256 routes")]
    RouteCount,
    #[error("invalid fleet {0}")]
    Invalid(&'static str),
    #[error("fleet contains duplicate {0}")]
    Duplicate(&'static str),
    #[error("fleet paths must be absolute and normalized")]
    InvalidPath,
    #[error("fleet workspace roots overlap")]
    OverlappingWorkspaces,
    #[error("invalid publication target or base")]
    InvalidPublication,
}

pub fn parse_json<G, C>(bytes: &[u8], options: ValidationOptions) -> Result<FleetConfig<G, C>, ConfigError>
where
    FleetConfig<G, C>: for<'de> Deserialize<'de>,
    G: Copy + TryInto<u16>,
    C: Copy + TryInto<u16>,
{
    if u64::try_from(bytes.len()).map_or(true, |size| size > MAX_CONFIG_BYTES) {
        return Err(ConfigError::Invalid("config size"));
    }
    let config: FleetConfig<G, C> = serde_json::from_slice(bytes)
        .map_err(|_| ConfigError::Invalid("JSON"))?;
    config.validate(options)?;
    Ok(config)
}

pub fn validate_config_path(path: &Path) -> Result<(), ConfigError> {
    validate_path(path)
}

impl<G, C> FleetConfig<G, C>
where
    G: Copy + TryInto<u16>,
    C: Copy + TryInto<u16>,
{
    pub fn lanes(&self) -> &[Lane<G, C>] { &self.lanes }

    pub fn route(&self, project_id: &str, role: &str) -> Option<&Route> {
        self.lanes.iter().find(|lane| lane.project_id == project_id)?
            .routes.iter().find(|route| route.role == role)
    }

    pub fn validate(&self, options: ValidationOptions) -> Result<(), ConfigError> {
        if options.require_active && !self.active { return Err(ConfigError::Inactive); }
        if self.lanes.is_empty() || self.lanes.len() > MAX_LANES { return Err(ConfigError::LaneCount); }
        if !(1..=400).contains(&self.policy.global_cap)
            || (self.policy.sol_low_auto_ratio != 20 && self.policy.sol_low_auto_ratio < 99)
        { return Err(ConfigError::Invalid("global policy")); }

        let mut keys = HashSet::with_capacity(self.lanes.len());
        let mut projects = HashSet::with_capacity(self.lanes.len());
        let mut names = HashSet::with_capacity(self.lanes.len());
        let mut workspace_identities = HashSet::with_capacity(self.lanes.len());
        let mut checkouts = HashSet::with_capacity(self.lanes.len());
        let mut states = HashSet::with_capacity(self.lanes.len());
        let mut workspaces = Vec::with_capacity(self.lanes.len());
        let mut worker_paths = HashSet::with_capacity(self.lanes.len() * 3);
        for lane in &self.lanes {
            for (field, value) in [("lane key", lane.key.as_str()), ("projectId", lane.project_id.as_str()),
                ("projectName", lane.project_name.as_str()), ("projectPrefix", lane.project_prefix.as_str()),
                ("modelPrefix", lane.model_prefix.as_str()), ("repoId", lane.repo_id.as_str()),
                ("ownerId", lane.owner_id.as_str()), ("owner", lane.owner.as_str())] {
                validate_string(field, value)?;
            }
            if let Some(actor) = lane.actor.as_deref() { validate_string("actor", actor)?; }
            let gpu_slots: u16 = lane.gpu_slots.try_into().map_err(|_| ConfigError::Invalid("GPU slots"))?;
            let max_active: u16 = lane.max_active.try_into().map_err(|_| ConfigError::Invalid("maxActive"))?;
            let _max_parked: u16 = lane.max_parked.try_into().map_err(|_| ConfigError::Invalid("maxParked"))?;
            if gpu_slots == 0 || max_active == 0 || gpu_slots > max_active { return Err(ConfigError::Invalid("lane capacity")); }
            if lane.pressure.sample_interval_secs == 0 || lane.pressure.max_age_secs == 0
                || lane.pressure.sample_interval_secs > lane.pressure.max_age_secs
                || lane.pressure.sample_interval_secs > 60 || lane.pressure.max_age_secs > 120
            { return Err(ConfigError::Invalid("pressure interval")); }
            if lane.routes.is_empty() || lane.routes.len() > MAX_ROUTES_PER_LANE { return Err(ConfigError::RouteCount); }
            validate_path(&lane.workspace_root)?;
            validate_path(&lane.checkout)?;
            validate_path(&lane.state_file)?;
            let checkout = normalized_path(&lane.checkout);
            let state = normalized_path(&lane.state_file);
            let workspace = normalized_path(&lane.workspace_root);
            let merge_state = normalized_path(&lane.state_file.with_extension("merge.json"));
            if !keys.insert(lane.key.as_str()) { return Err(ConfigError::Duplicate("lane key")); }
            if !projects.insert(lane.project_id.as_str()) { return Err(ConfigError::Duplicate("projectId")); }
            if !names.insert(lane.project_name.as_str()) { return Err(ConfigError::Duplicate("projectName")); }
            if !workspace_identities.insert((lane.repo_id.as_str(), lane.owner_id.as_str())) {
                return Err(ConfigError::Duplicate("workspace identity"));
            }
            if !checkouts.insert(checkout.clone()) { return Err(ConfigError::Duplicate("checkout path")); }
            if !states.insert(state.clone()) { return Err(ConfigError::Duplicate("stateFile path")); }
            if workspaces.iter().any(|existing: &PathBuf| existing.starts_with(&workspace) || workspace.starts_with(existing)) {
                return Err(ConfigError::OverlappingWorkspaces);
            }
            workspaces.push(workspace);
            if options.strict_merge_paths && (merge_state == checkout || merge_state == lane.checkout
                || !worker_paths.insert(checkout.clone()) || !worker_paths.insert(state.clone())
                || !worker_paths.insert(merge_state)) { return Err(ConfigError::Duplicate("worker path")); }
            validate_routes(&lane.routes)?;
            if let Some(publication) = &lane.publication { validate_publication(publication, options.strict_merge_paths)?; }
        }
        Ok(())
    }
}

fn deserialize_effort<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where D: serde::Deserializer<'de> {
    String::deserialize(deserializer).map(Some)
}

fn validate_routes(routes: &[Route]) -> Result<(), ConfigError> {
    let mut roles = HashSet::with_capacity(routes.len());
    for route in routes {
        validate_string("route role", &route.role)?;
        validate_string("route provider", &route.provider)?;
        validate_string("route model", &route.model)?;
        match (route.provider.as_str(), route.model.as_str(), route.effort.as_deref()) {
            ("ai-deals", "auto", None) | ("openai-codex", "gpt-6.2-sol", Some("low")) => {}
            _ => return Err(ConfigError::Invalid("route identity")),
        }
        if let Some(effort) = route.effort.as_deref() { validate_string("route effort", effort)?; }
        if !roles.insert(route.role.as_str()) { return Err(ConfigError::Duplicate("route role")); }
    }
    Ok(())
}

fn validate_string(_field: &'static str, value: &str) -> Result<(), ConfigError> {
    if value.trim().is_empty() || value.len() > MAX_STRING_LENGTH || value.chars().any(char::is_control) {
        return Err(ConfigError::Invalid("string field"));
    }
    Ok(())
}

fn validate_path(path: &Path) -> Result<(), ConfigError> {
    if !path.is_absolute() || path == Path::new("/") || path.components().any(|c| c == Component::ParentDir) {
        return Err(ConfigError::InvalidPath);
    }
    let bytes = path.as_os_str().as_encoded_bytes();
    let normalized = bytes.starts_with(b"/") && bytes.len() > 1
        && bytes[1..].split(|byte| *byte == b'/').all(|part| !part.is_empty() && part != b"." && part != b"..");
    if !normalized { return Err(ConfigError::InvalidPath); }
    Ok(())
}

fn normalized_path(path: &Path) -> PathBuf { path.components().collect() }

fn validate_publication(publication: &Publication, strict: bool) -> Result<(), ConfigError> {
    validate_string("publication target", &publication.target).map_err(|_| ConfigError::InvalidPublication)?;
    validate_string("publication base", &publication.base).map_err(|_| ConfigError::InvalidPublication)?;
    let mut parts = publication.target.split('/');
    let owner = parts.next().unwrap_or_default();
    let repository = parts.next().unwrap_or_default();
    if owner.is_empty() || repository.is_empty() || parts.next().is_some() { return Err(ConfigError::InvalidPublication); }
    if strict && ![owner, repository].iter().all(|part| part.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))) {
        return Err(ConfigError::InvalidPublication);
    }
    if strict && !valid_branch(&publication.base) { return Err(ConfigError::InvalidPublication); }
    Ok(())
}

fn valid_branch(branch: &str) -> bool {
    !branch.is_empty() && !branch.starts_with('-') && !branch.starts_with('/') && !branch.ends_with('/') && !branch.ends_with('.')
        && !branch.contains("..") && !branch.contains("@{") && !branch.contains("//")
        && !branch.bytes().any(|b| b.is_ascii_control() || matches!(b, b' ' | b'~' | b'^' | b':' | b'?' | b'*' | b'[' | b'\\'))
}

#[cfg(test)]
mod tests {
    use super::{parse_json, validate_config_path, FleetConfig, ValidationOptions, MAX_CONFIG_BYTES};
    use std::path::Path;

    const VALID: &str = r#"{"active":true,"policy":{"globalCap":10,"solLowAutoRatio":99,"budgets":{"builds":0,"gpuSlots":0,"memoryBytes":0,"diskBytes":0}},"lanes":[{"key":"lane","projectName":"project","projectId":"project-id","projectPrefix":"p","modelPrefix":"m","repoId":"repo-id","ownerId":"owner-id","owner":"owner","workspaceRoot":"/tmp/work","checkout":"/tmp/checkout","stateFile":"/tmp/state.json","gpuSlots":1,"maxActive":8,"maxParked":0,"pressure":{"lowDiskBytes":0,"lowMemoryBytes":0,"sampleIntervalSecs":5,"maxAgeSecs":15},"routes":[{"role":"triage","provider":"ai-deals","model":"auto","resources":{"builds":0,"gpuSlots":0,"memoryBytes":0,"diskBytes":0}}]}]}"#;

    #[test]
    fn accepts_runtime_zero_budget_and_parked_limits() -> Result<(), Box<dyn std::error::Error>> {
        let config: FleetConfig = parse_json(VALID.as_bytes(), ValidationOptions::RUNTIME)?;
        assert_eq!(config.lanes[0].max_parked, 0);
        assert_eq!(config.policy.budgets.gpu_slots, 0);
        Ok(())
    }

    #[test]
    fn publication_requirements_default_to_off_and_must_be_booleans() -> Result<(), Box<dyn std::error::Error>> {
        let with = |options: &str| VALID.replace("\"routes\":", &format!("\"publication\":{{\"target\":\"owner/repo\",\"base\":\"main\"{options}}},\"routes\":"));
        let flags = |options: &str| -> Result<_, super::ConfigError> {
            let config = parse_json::<u16, u16>(with(options).as_bytes(), ValidationOptions::MERGE)?;
            Ok(config.lanes[0].publication.as_ref().map(|publication| (publication.require_reviewer_identity, publication.require_signed_receipt)))
        };
        assert_eq!(flags("")?, Some((false, false)));
        assert_eq!(flags(",\"requireReviewerIdentity\":true")?, Some((true, false)));
        assert_eq!(flags(",\"requireSignedReceipt\":true")?, Some((false, true)));
        for malformed in [",\"requireSignedReceipt\":\"true\"", ",\"requireReviewerIdentity\":null", ",\"requireReceipt\":true"] {
            assert!(flags(malformed).is_err(), "{malformed}");
        }
        Ok(())
    }

    #[test]
    fn accepts_supported_sol_low_route_identity() {
        let input = VALID
            .replace("\"provider\":\"ai-deals\"", "\"provider\":\"openai-codex\"")
            .replace("\"model\":\"auto\"", "\"model\":\"gpt-6.2-sol\",\"effort\":\"low\"");
        assert!(parse_json::<u16, u16>(input.as_bytes(), ValidationOptions::RUNTIME).is_ok());
    }

    #[test]
    fn rejects_bad_ratio_capacity_and_route_identity() {
        for invalid in [
            VALID.replace("\"solLowAutoRatio\":99", "\"solLowAutoRatio\":21"),
            VALID.replace("\"gpuSlots\":1,\"maxActive\":8", "\"gpuSlots\":9,\"maxActive\":8"),
            VALID.replace("\"model\":\"auto\"", "\"model\":\"unknown\""),
        ] {
            assert!(parse_json::<u16, u16>(invalid.as_bytes(), ValidationOptions::RUNTIME).is_err());
        }
    }

    #[test]
    fn rejects_null_effort_and_non_normalized_paths() {
        let effort = VALID.replace("\"model\":\"auto\"", "\"model\":\"auto\",\"effort\":null");
        let path = VALID.replace("/tmp/work", "/tmp/../work");
        assert!(parse_json::<u16, u16>(effort.as_bytes(), ValidationOptions::RUNTIME).is_err());
        assert!(parse_json::<u16, u16>(path.as_bytes(), ValidationOptions::RUNTIME).is_err());
    }

    #[test]
    fn keeps_feeder_gpu_type_but_rejects_out_of_range_capacity() {
        let input = VALID.replace("\"gpuSlots\":1,\"maxActive\":8", "\"gpuSlots\":65536,\"maxActive\":65536");
        assert!(parse_json::<usize, usize>(input.as_bytes(), ValidationOptions::RUNTIME).is_err());
        assert!(parse_json::<usize, usize>(VALID.as_bytes(), ValidationOptions::RUNTIME).is_ok());
    }

    #[test]
    fn config_paths_must_be_absolute_normalized_non_root_paths() {
        assert!(validate_config_path(Path::new("/tmp/config.json")).is_ok());
        assert!(validate_config_path(Path::new("config.json")).is_err());
        assert!(validate_config_path(Path::new("/tmp/../config.json")).is_err());
        assert!(validate_config_path(Path::new("/")).is_err());
    }

    #[test]
    fn rejects_empty_or_oversized_actor_and_incompatible_effort() {
        for invalid in [
            VALID.replace("\"owner\":\"owner\"", "\"owner\":\"owner\",\"actor\":\" \""),
            VALID.replace("\"owner\":\"owner\"", &format!("\"owner\":\"owner\",\"actor\":\"{}\"", "a".repeat(513))),
            VALID.replace("\"model\":\"auto\"", "\"model\":\"auto\",\"effort\":\"low\""),
        ] {
            assert!(parse_json::<u16, u16>(invalid.as_bytes(), ValidationOptions::RUNTIME).is_err());
        }
    }

    #[test]
    fn rejects_workspace_root_overlap_and_config_size_overflow() {
        let second_lane = VALID.replace(
            "\"lanes\":[{",
            "\"lanes\":[{\"key\":\"lane2\",\"projectName\":\"project2\",\"projectId\":\"project-id2\",\"projectPrefix\":\"p2\",\"modelPrefix\":\"m2\",\"repoId\":\"repo-id2\",\"ownerId\":\"owner-id2\",\"owner\":\"owner2\",\"workspaceRoot\":\"/tmp/work/child\",\"checkout\":\"/tmp/checkout2\",\"stateFile\":\"/tmp/state2.json\",\"gpuSlots\":1,\"maxActive\":8,\"maxParked\":0,\"pressure\":{\"lowDiskBytes\":0,\"lowMemoryBytes\":0,\"sampleIntervalSecs\":5,\"maxAgeSecs\":15},\"routes\":[{\"role\":\"triage\",\"provider\":\"ai-deals\",\"model\":\"auto\",\"resources\":{\"builds\":0,\"gpuSlots\":0,\"memoryBytes\":0,\"diskBytes\":0}}]},{",
        );
        assert!(parse_json::<u16, u16>(&vec![b' '; MAX_CONFIG_BYTES as usize + 1], ValidationOptions::RUNTIME).is_err());
        assert!(parse_json::<u16, u16>(second_lane.as_bytes(), ValidationOptions::RUNTIME).is_err());
        let duplicated_workspace = second_lane.replace("/tmp/work/child", "/tmp/work");
        assert!(parse_json::<u16, u16>(duplicated_workspace.as_bytes(), ValidationOptions::RUNTIME).is_err());
    }
}
