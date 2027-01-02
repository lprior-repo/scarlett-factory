use std::collections::HashSet;
use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use scarlett_core::fleet::{FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use serde::Deserialize;
pub use scarlett_types::Tier as StationTier;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::fleet_identity::{FleetIdentityError, ProviderIdentity};
use crate::fleet_pressure::{PressureConfig, PressureError};
use crate::fleet_workspace::{WorkspaceError, WorkspaceRoot, WorkspaceScope, WorkspaceScopes};

const CONFIG_ENV: &str = "SCARLETT_FLEET_CONFIG";
const CONFIG_LIMIT: u64 = 1_048_576;
const MAX_LANES: usize = 64;
const MAX_ROUTES_PER_LANE: usize = 256;
const MAX_STRING_LENGTH: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetConfig {
    policy: FleetPolicy,
    lanes: Vec<FleetLaneConfig>,
    workspace_scopes: WorkspaceScopes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetLaneConfig {
    key: String,
    project_id: String,
    project_name: String,
    repo_id: String,
    owner_id: String,
    owner: String,
    actor: Option<String>,
    workspace_root: WorkspaceRoot,
    checkout: PathBuf,
    state_file: PathBuf,
    gpu_slots: u16,
    max_active: u16,
    max_parked: u16,
    project_prefix: String,
    model_prefix: String,
    publication: Option<Publication>,
    pressure: PressureConfig,
    pub(crate) compute: Option<crate::pg::fleet::scheduler::ComputeProfile>,
    routes: Vec<FleetRoute>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetRoute {
    role: String,
    identity: ProviderIdentity,
    station_tier: Option<scarlett_types::Tier>,
    provider_funding_scope: String,
    resources: ResourceCharge,
    escalation: Option<Escalation>,
    exploration: Option<Exploration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Escalation {
    after_failures: u32,
    route: Box<FleetRoute>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Exploration {
    percent: u8,
    route: Box<FleetRoute>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteTier {
    Base,
    Escalated,
    Exploring,
}

impl RouteTier {

    pub const fn code(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Escalated => "escalated",
            Self::Exploring => "exploring",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Publication {
    target: String,
    base: String,
}

#[derive(Debug, Error)]
pub enum FleetConfigError {
    #[error("SCARLETT_FLEET_CONFIG is not a valid path: {0}")]
    InvalidEnvironmentPath(String),
    #[error("fleet config file exceeds the 1 MiB limit")]
    TooLarge,
    #[error("fleet config file could not be read: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid fleet config JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("fleet policy is invalid: {0}")]
    Policy(#[from] scarlett_core::fleet::FleetError),
    #[error("fleet model identity is invalid: {0}")]
    Identity(#[from] FleetIdentityError),
    #[error("fleet workspace is invalid: {0}")]
    Workspace(#[from] WorkspaceError),
    #[error("fleet pressure configuration is invalid: {0}")]
    Pressure(#[from] PressureError),
    #[error("fleet config must explicitly set active to true")]
    Inactive,
    #[error("fleet config must contain between 1 and 64 lanes")]
    LaneCount,
    #[error("fleet lane must contain between 1 and 256 routes")]
    RouteCount,
    #[error("fleet config contains an empty or invalid {0}")]
    InvalidField(&'static str),
    #[error("fleet config contains duplicate {0}")]
    Duplicate(&'static str),
    #[error("configured project has no route for the requested role")]
    MissingRoute,
    #[error(
        "the {0} route uses a Sol model that can never start: globalCap must be above solLowAutoRatio"
    )]
    UnreachableTier(&'static str),
    #[error("fleet path is not an absolute normalized path: {0}")]
    InvalidPath(PathBuf),
    #[error("fleet publication target must be canonical owner/repo and base must be non-empty")]
    InvalidPublication,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawFleetConfig {
    active: bool,
    policy: RawPolicy,
    lanes: Vec<RawLane>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawPolicy {
    global_cap: u16,
    sol_low_auto_ratio: u16,
    budgets: RawResources,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawResources {
    builds: u16,
    gpu_slots: u16,
    memory_bytes: u64,
    disk_bytes: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawLane {
    key: String,
    project_id: String,
    project_name: String,
    project_prefix: String,
    model_prefix: String,
    repo_id: String,
    owner_id: String,
    owner: String,
    #[serde(default)]
    actor: Option<String>,
    workspace_root: PathBuf,
    checkout: PathBuf,
    state_file: PathBuf,
    gpu_slots: u16,
    max_active: u16,
    max_parked: u16,
    pressure: RawPressure,
    compute: Option<crate::pg::fleet::scheduler::ComputeProfile>,
    routes: Vec<RawRoute>,
    #[serde(default)]
    publication: Option<RawPublication>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawPressure {
    low_disk_bytes: u64,
    low_memory_bytes: u64,
    sample_interval_secs: u64,
    max_age_secs: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawRoute {
    role: String,
    provider: String,
    model: String,
    station_tier: Option<scarlett_types::Tier>,
    #[serde(default, deserialize_with = "deserialize_provider_funding_scope")]
    provider_funding_scope: Option<String>,
    #[serde(default, deserialize_with = "deserialize_effort")]
    effort: Option<String>,
    resources: RawResources,
    #[serde(default)]
    escalation: Option<RawEscalation>,
    #[serde(default)]
    exploration: Option<RawExploration>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawEscalation {
    #[serde(default = "default_escalation_attempts")]
    after_failures: u32,
    route: RawTierRoute,
    reason: String,
    remove_when: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawExploration {
    #[serde(default = "default_exploration_percent")]
    percent: u8,
    route: RawTierRoute,
    reason: String,
    remove_when: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawTierRoute {
    provider: String,
    model: String,
    station_tier: Option<scarlett_types::Tier>,
    #[serde(default, deserialize_with = "deserialize_provider_funding_scope")]
    provider_funding_scope: Option<String>,
    #[serde(default, deserialize_with = "deserialize_effort")]
    effort: Option<String>,
    resources: RawResources,
}

fn default_escalation_attempts() -> u32 {
    3
}

fn default_exploration_percent() -> u8 {
    5
}

impl RawTierRoute {
    fn into_route(
        self,
        base: &FleetRoute,
        tier: &'static str,
        policy: FleetPolicy,
    ) -> Result<Box<FleetRoute>, FleetConfigError> {
        let identity = ProviderIdentity::new(self.provider, self.model, self.effort)?;
        if identity == base.identity {
            return Err(FleetConfigError::Duplicate("route model"));
        }
        if identity.model_tier() == ModelTier::SolLow
            && policy.global_cap <= policy.sol_low_auto_ratio
        {
            return Err(FleetConfigError::UnreachableTier(tier));
        }
        let provider_funding_scope = self
            .provider_funding_scope
            .unwrap_or_else(|| format!("{}:{tier}", base.provider_funding_scope));
        validate_string("provider funding scope", &provider_funding_scope)?;
        let resources = self.resources.into_charge();
        validate_route_resources(&identity, resources)?;
        Ok(Box::new(FleetRoute {
            role: base.role.clone(),
            identity,
            station_tier: self.station_tier,
            provider_funding_scope,
            resources,
            escalation: None,
            exploration: None,
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPublication {
    target: String,
    base: String,
    // The merge worker enforces these two. The server reads the same file, so it
    // has to accept them.
    #[serde(default, rename = "requireReviewerIdentity")]
    _require_reviewer_identity: bool,
    #[serde(default, rename = "requireSignedReceipt")]
    _require_signed_receipt: bool,
}

fn deserialize_provider_funding_scope<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    String::deserialize(deserializer).map(Some)
}

fn deserialize_effort<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    String::deserialize(deserializer).map(Some)
}

impl FleetConfig {
    pub fn load_from_env() -> Result<Option<Self>, FleetConfigError> {
        Self::load_from_env_value(env::var_os(CONFIG_ENV))
    }

    fn load_from_env_value(
        path: Option<std::ffi::OsString>,
    ) -> Result<Option<Self>, FleetConfigError> {
        match path {
            None => Ok(None),
            Some(path) if path.is_empty() => Err(FleetConfigError::InvalidEnvironmentPath(
                CONFIG_ENV.to_owned(),
            )),
            Some(path) => Self::load(Path::new(&path)).map(Some),
        }
    }

    pub fn load(path: &Path) -> Result<Self, FleetConfigError> {
        validate_absolute_normalized(path)?;
        if fs::symlink_metadata(path)?.file_type().is_symlink() {
            return Err(FleetConfigError::InvalidPath(path.to_path_buf()));
        }
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(FleetConfigError::InvalidPath(path.to_path_buf()));
        }
        let mut bytes = Vec::new();
        file.take(CONFIG_LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() > CONFIG_LIMIT as usize {
            return Err(FleetConfigError::TooLarge);
        }
        let raw: RawFleetConfig = serde_json::from_slice(&bytes)?;
        Self::from_raw(raw)
    }

    pub fn policy(&self) -> FleetPolicy {
        self.policy
    }

    pub fn lanes(&self) -> &[FleetLaneConfig] {
        &self.lanes
    }

    pub fn lane(&self, project_id: &str) -> Option<&FleetLaneConfig> {
        self.lanes.iter().find(|lane| lane.project_id == project_id)
    }

    pub fn route_for_role(&self, project_id: &str, role: &str) -> Option<&FleetRoute> {
        self.lane(project_id)?.route(role)
    }

    pub fn configured_route_for_role(
        &self,
        project_id: &str,
        role: &str,
    ) -> Result<Option<&FleetRoute>, FleetConfigError> {
        let Some(lane) = self.lane(project_id) else {
            return Ok(None);
        };
        lane.route(role)
            .map(Some)
            .ok_or(FleetConfigError::MissingRoute)
    }

    pub fn workspace_scopes(&self) -> &WorkspaceScopes {
        &self.workspace_scopes
    }

    fn from_raw(raw: RawFleetConfig) -> Result<Self, FleetConfigError> {
        if !raw.active {
            return Err(FleetConfigError::Inactive);
        }
        if raw.lanes.is_empty() || raw.lanes.len() > MAX_LANES {
            return Err(FleetConfigError::LaneCount);
        }
        let policy = FleetPolicy::new(
            raw.policy.global_cap,
            raw.policy.sol_low_auto_ratio,
            raw.policy.budgets.into_budget(),
        )?;
        let mut lanes = Vec::with_capacity(raw.lanes.len());
        let mut projects = HashSet::with_capacity(raw.lanes.len());
        let mut project_names = HashSet::with_capacity(raw.lanes.len());
        let mut keys = HashSet::with_capacity(raw.lanes.len());
        let mut checkouts = HashSet::with_capacity(raw.lanes.len());
        let mut normalized_checkouts = HashSet::with_capacity(raw.lanes.len());
        let mut state_files = HashSet::with_capacity(raw.lanes.len());
        let mut normalized_states = HashSet::with_capacity(raw.lanes.len());
        let mut workspace_roots = HashSet::with_capacity(raw.lanes.len());
        let mut scopes = Vec::with_capacity(raw.lanes.len());
        for raw_lane in raw.lanes {
            validate_string("lane key", &raw_lane.key)?;
            if let Some(profile) = &raw_lane.compute {
                profile.validate()?;
            }
            validate_string("projectId", &raw_lane.project_id)?;
            validate_string("projectName", &raw_lane.project_name)?;
            validate_string("projectPrefix", &raw_lane.project_prefix)?;
            validate_string("modelPrefix", &raw_lane.model_prefix)?;
            validate_string("repoId", &raw_lane.repo_id)?;
            validate_string("ownerId", &raw_lane.owner_id)?;
            validate_string("owner", &raw_lane.owner)?;
            if let Some(actor) = raw_lane.actor.as_deref() {
                validate_string("actor", actor)?;
            }
            if raw_lane.pressure.sample_interval_secs == 0 || raw_lane.pressure.max_age_secs == 0 {
                return Err(FleetConfigError::InvalidField("pressure interval"));
            }
            if !keys.insert(raw_lane.key.clone()) {
                return Err(FleetConfigError::Duplicate("lane key"));
            }
            if !projects.insert(raw_lane.project_id.clone()) {
                return Err(FleetConfigError::Duplicate("projectId"));
            }
            if !project_names.insert(raw_lane.project_name.clone()) {
                return Err(FleetConfigError::Duplicate("projectName"));
            }
            if raw_lane.gpu_slots == 0
                || raw_lane.max_active == 0
                || raw_lane.gpu_slots > raw_lane.max_active
            {
                return Err(FleetConfigError::InvalidField("lane capacity"));
            }
            validate_absolute_normalized(&raw_lane.checkout)?;
            validate_absolute_normalized(&raw_lane.state_file)?;
            validate_absolute_normalized(&raw_lane.workspace_root)?;
            if !checkouts.insert(raw_lane.checkout.clone())
                || !normalized_checkouts.insert(normalized_path(&raw_lane.checkout))
            {
                return Err(FleetConfigError::Duplicate("checkout path"));
            }
            if !state_files.insert(raw_lane.state_file.clone())
                || !normalized_states.insert(normalized_path(&raw_lane.state_file))
            {
                return Err(FleetConfigError::Duplicate("stateFile path"));
            }
            if !workspace_roots.insert(normalized_path(&raw_lane.workspace_root)) {
                return Err(FleetConfigError::Duplicate("workspaceRoot path"));
            }
            let workspace_root = WorkspaceRoot::open(&raw_lane.workspace_root)?;
            let scope = WorkspaceScope::new(
                raw_lane.repo_id.clone(),
                raw_lane.owner_id.clone(),
                workspace_root.clone(),
            )?;
            scopes.push(scope);
            let mut route_roles = HashSet::with_capacity(raw_lane.routes.len());
            if raw_lane.routes.is_empty() || raw_lane.routes.len() > MAX_ROUTES_PER_LANE {
                return Err(FleetConfigError::RouteCount);
            }
            let routes = raw_lane
                .routes
                .into_iter()
                .map(|route| {
                    validate_role(&route.role)?;
                    if !route_roles.insert(route.role.clone()) {
                        return Err(FleetConfigError::Duplicate("route role"));
                    }
                    let identity =
                        ProviderIdentity::new(route.provider, route.model, route.effort)?;
                    let provider_funding_scope = route
                        .provider_funding_scope
                        .unwrap_or_else(|| format!("fleet:{}:{}", raw_lane.project_id, route.role));
                    validate_string("provider funding scope", &provider_funding_scope)?;
                    let resources = route.resources.into_charge();
                    validate_route_resources(&identity, resources)?;
                    let mut base = FleetRoute {
                        role: route.role,
                        identity,
                        station_tier: route.station_tier,
                        provider_funding_scope,
                        resources,
                        escalation: None,
                        exploration: None,
                    };
                    if let Some(raw) = route.escalation {
                        validate_string("escalation reason", &raw.reason)?;
                        validate_string("escalation removeWhen", &raw.remove_when)?;
                        if raw.after_failures == 0 {
                            return Err(FleetConfigError::InvalidField("escalation afterFailures"));
                        }
                        base.escalation = Some(Escalation {
                            after_failures: raw.after_failures,
                            route: raw.route.into_route(&base, "escalation", policy)?,
                        });
                    }
                    if let Some(raw) = route.exploration {
                        validate_string("exploration reason", &raw.reason)?;
                        validate_string("exploration removeWhen", &raw.remove_when)?;
                        if !(1..=100).contains(&raw.percent) {
                            return Err(FleetConfigError::InvalidField("exploration percent"));
                        }
                        base.exploration = Some(Exploration {
                            percent: raw.percent,
                            route: raw.route.into_route(&base, "exploration", policy)?,
                        });
                    }
                    Ok(base)
                })
                .collect::<Result<Vec<_>, FleetConfigError>>()?;
            let pressure = PressureConfig::new(
                workspace_root.path().to_path_buf(),
                raw_lane.pressure.low_disk_bytes,
                raw_lane.pressure.low_memory_bytes,
                Duration::from_secs(raw_lane.pressure.sample_interval_secs),
                Duration::from_secs(raw_lane.pressure.max_age_secs),
            )?;
            let publication = raw_lane
                .publication
                .map(RawPublication::try_into)
                .transpose()?;
            lanes.push(FleetLaneConfig {
                key: raw_lane.key,
                project_id: raw_lane.project_id,
                project_name: raw_lane.project_name,
                repo_id: raw_lane.repo_id,
                owner_id: raw_lane.owner_id,
                owner: raw_lane.owner,
                actor: raw_lane.actor,
                workspace_root,
                checkout: raw_lane.checkout,
                state_file: raw_lane.state_file,
                compute: raw_lane.compute,
                gpu_slots: raw_lane.gpu_slots,
                max_active: raw_lane.max_active,
                max_parked: raw_lane.max_parked,
                project_prefix: raw_lane.project_prefix,
                model_prefix: raw_lane.model_prefix,
                publication,
                pressure,
                routes,
            });
        }
        let workspace_scopes = WorkspaceScopes::new(scopes)?;
        Ok(Self {
            policy,
            lanes,
            workspace_scopes,
        })
    }
}

impl RawResources {
    fn into_budget(self) -> ResourceBudget {
        ResourceBudget {
            builds: self.builds,
            gpu_slots: self.gpu_slots,
            memory_bytes: self.memory_bytes,
            disk_bytes: self.disk_bytes,
        }
    }

    fn into_charge(self) -> ResourceCharge {
        ResourceCharge {
            builds: self.builds,
            gpu_slots: self.gpu_slots,
            memory_bytes: self.memory_bytes,
            disk_bytes: self.disk_bytes,
        }
    }
}

impl TryFrom<RawPublication> for Publication {
    type Error = FleetConfigError;

    fn try_from(value: RawPublication) -> Result<Self, Self::Error> {
        validate_string("publication target", &value.target)?;
        validate_string("publication base", &value.base)?;
        let mut parts = value.target.split('/');
        let owner = parts.next();
        let repo = parts.next();
        if owner.is_none_or(str::is_empty)
            || repo.is_none_or(str::is_empty)
            || parts.next().is_some()
        {
            return Err(FleetConfigError::InvalidPublication);
        }
        Ok(Self {
            target: value.target,
            base: value.base,
        })
    }
}

impl FleetLaneConfig {
    pub fn key(&self) -> &str {
        &self.key
    }
    pub fn project_id(&self) -> &str {
        &self.project_id
    }
    pub fn project_name(&self) -> &str {
        &self.project_name
    }
    pub fn repo_id(&self) -> &str {
        &self.repo_id
    }
    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }
    pub fn owner(&self) -> &str {
        &self.owner
    }
    pub fn actor(&self) -> Option<&str> {
        self.actor.as_deref()
    }
    pub fn workspace_root(&self) -> &Path {
        self.workspace_root.path()
    }
    pub fn checkout(&self) -> &Path {
        &self.checkout
    }
    pub fn state_file(&self) -> &Path {
        &self.state_file
    }
    pub fn gpu_slots(&self) -> u16 {
        self.gpu_slots
    }
    pub fn max_active(&self) -> u16 {
        self.max_active
    }
    pub fn max_parked(&self) -> u16 {
        self.max_parked
    }
    pub fn project_prefix(&self) -> &str {
        &self.project_prefix
    }
    pub fn model_prefix(&self) -> &str {
        &self.model_prefix
    }
    pub fn publication(&self) -> Option<&Publication> {
        self.publication.as_ref()
    }
    pub fn pressure(&self) -> &PressureConfig {
        &self.pressure
    }
    pub fn pressure_config(&self) -> Result<PressureConfig, PressureError> {
        Ok(self.pressure.clone())
    }
    pub fn routes(&self) -> &[FleetRoute] {
        &self.routes
    }

    pub fn route(&self, role: &str) -> Option<&FleetRoute> {
        self.routes.iter().find(|route| route.role == role)
    }
}

impl FleetRoute {
    pub fn role(&self) -> &str {
        &self.role
    }
    pub fn identity(&self) -> &ProviderIdentity {
        &self.identity
    }

    pub const fn station_tier(&self) -> Option<scarlett_types::Tier> {
        self.station_tier
    }
    pub fn provider_funding_scope(&self) -> &str {
        &self.provider_funding_scope
    }
    pub fn model_tier(&self) -> ModelTier {
        self.identity.model_tier()
    }
    pub fn resources(&self) -> ResourceCharge {
        self.resources
    }

    pub fn is_tiered(&self) -> bool {
        self.escalation.is_some() || self.exploration.is_some()
    }

    pub fn cheap_attempt_limit(&self) -> u32 {
        self.escalation.as_ref().map_or(3, |tier| tier.after_failures.min(3))
    }

    pub fn route_for_model_tier(&self, required: ModelTier) -> Option<(RouteTier, &FleetRoute)> {
        self.model_routes(required).next()
    }

    pub(crate) fn model_routes(&self, required: ModelTier) -> impl Iterator<Item = (RouteTier, &FleetRoute)> {
        let candidates = [
            Some((RouteTier::Base, self)),
            self.escalation.as_ref().map(|tier| (RouteTier::Escalated, tier.route.as_ref())),
            self.exploration.as_ref().map(|tier| (RouteTier::Exploring, tier.route.as_ref())),
        ];
        candidates.into_iter().flatten().filter(move |(_, route)| route.model_tier() == required)
    }

    pub fn route_for_station_tier(&self, required: StationTier) -> Option<(RouteTier, &FleetRoute)> {
        let routes = [
            Some((RouteTier::Base, self)),
            self.escalation.as_ref().map(|tier| (RouteTier::Escalated, tier.route.as_ref())),
            self.exploration.as_ref().map(|tier| (RouteTier::Exploring, tier.route.as_ref())),
        ];
        routes.into_iter().flatten().find(|(_, route)| {
            route.identity().station_tier().or(route.station_tier()) == Some(required)
        })
    }

    pub fn choose_for_difficulty(&self, work_item_id: &str, failed_tries: u32, difficulty: Option<crate::pg::difficulty_routing::Difficulty>) -> Option<(RouteTier, &FleetRoute)> {
        use crate::pg::difficulty_routing::Difficulty;
        match self.role.as_str() {
            "review" | "reviewer" | "triage" => return self.route_for_model_tier(ModelTier::Mid),
            "plan" | "planner" | "contract" => return self.route_for_model_tier(ModelTier::Smart),
            _ => (),
        }
        match difficulty {
            Some(Difficulty::Hard) => return self.route_for_model_tier(ModelTier::Smart),
            Some(Difficulty::Triage) => return self.route_for_model_tier(ModelTier::Mid),
            Some(Difficulty::Learned(StationTier::Mid)) => return self.route_for_station_tier(StationTier::Mid),
            Some(Difficulty::Learned(StationTier::Smart)) => return self.route_for_model_tier(ModelTier::Smart),
            _ => (),
        }
        let cheap = self.route_for_station_tier(StationTier::Cheap);
        let moderate = matches!(difficulty, Some(Difficulty::Moderate | Difficulty::Learned(StationTier::Cheap)));
        if cheap.is_some() && (failed_tries >= self.cheap_attempt_limit() || (moderate && failed_tries > 0)) {
            return self.route_for_station_tier(StationTier::Mid);
        }
        if difficulty.is_none() {
            return Some(self.choose(work_item_id, failed_tries));
        }
        if let Some(cheap) = cheap {
            let trial = self.choose(work_item_id, failed_tries);
            if trial.0 == RouteTier::Exploring && !matches!(difficulty, Some(Difficulty::Learned(_)))
                && matches!(trial.1.identity().station_tier().or(trial.1.station_tier()),
                    Some(StationTier::Cheap) | Some(StationTier::Mid) if moderate)
            {
                return Some(trial);
            }
            return Some(cheap);
        }
        if moderate && let Some(mid) = self.route_for_station_tier(StationTier::Mid) {
            return Some(mid);
        }
        if self.identity().station_tier().is_some() || self.station_tier().is_some()
            || matches!(difficulty, Some(Difficulty::Learned(_)))
        {
            return None;
        }
        if moderate && failed_tries > 0 {
            return self.escalation.as_ref().filter(|tier| tier.route.model_tier() == ModelTier::SolLow)
                .map(|tier| (RouteTier::Escalated, tier.route.as_ref()));
        }
        Some((RouteTier::Base, self))
    }

    pub fn choose(&self, work_item_id: &str, failed_tries: u32) -> (RouteTier, &FleetRoute) {
        if let Some(escalation) = &self.escalation
            && failed_tries >= escalation.after_failures
        {
            return (RouteTier::Escalated, &escalation.route);
        }
        if let Some(exploration) = &self.exploration
            && failed_tries == 0
            && card_share(work_item_id) < exploration.percent
        {
            return (RouteTier::Exploring, &exploration.route);
        }
        (RouteTier::Base, self)
    }
}

fn card_share(work_item_id: &str) -> u8 {
    let digest = Sha256::digest(work_item_id.as_bytes());
    let mut head = [0; 8];
    head.copy_from_slice(&digest[..8]);
    (u64::from_be_bytes(head) % 100) as u8
}

impl Publication {
    pub fn target(&self) -> &str {
        &self.target
    }
    pub fn base(&self) -> &str {
        &self.base
    }
}

fn validate_route_resources(identity: &ProviderIdentity, resources: ResourceCharge) -> Result<(), FleetConfigError> {
    if identity.model_tier() == ModelTier::LocalGpu && resources.gpu_slots == 0 {
        return Err(FleetConfigError::InvalidField("local GPU route requires a GPU slot"));
    }
    Ok(())
}

fn validate_role(role: &str) -> Result<(), FleetConfigError> {
    validate_string("route role", role)
}

fn validate_string(field: &'static str, value: &str) -> Result<(), FleetConfigError> {
    if value.trim().is_empty()
        || value.len() > MAX_STRING_LENGTH
        || value.chars().any(char::is_control)
    {
        return Err(FleetConfigError::InvalidField(field));
    }
    Ok(())
}

fn normalized_path(path: &Path) -> PathBuf {
    path.components().collect()
}

fn validate_absolute_normalized(path: &Path) -> Result<(), FleetConfigError> {
    let bytes = path.as_os_str().as_encoded_bytes();
    let normalized = bytes.starts_with(b"/")
        && bytes.len() > 1
        && bytes[1..]
            .split(|byte| *byte == b'/')
            .all(|part| !part.is_empty() && part != b"." && part != b"..");
    if !normalized || !path.is_absolute() {
        return Err(FleetConfigError::InvalidPath(path.to_path_buf()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use serde_json::json;
    use tempfile::tempdir;

    use super::{FleetConfig, FleetConfigError, RouteTier};
    use scarlett_core::fleet::{ModelTier, ResourceCharge};

    fn config(root: &std::path::Path) -> serde_json::Value {
        json!({
            "active": true,
            "policy": {"globalCap": 4, "solLowAutoRatio": 99,
                "budgets": {"builds": 8, "gpuSlots": 4, "memoryBytes": 9000, "diskBytes": 9000}},
            "lanes": [{
                "key": "lane", "projectId": "p1", "projectName": "Project One",
                "projectPrefix": "P", "modelPrefix": "ai-deals/auto", "repoId": "repo1",
                "ownerId": "owner1", "owner": "Owner", "actor": "actor",
                "workspaceRoot": root, "checkout": root, "stateFile": root.join("state.json"),
                "gpuSlots": 2, "maxActive": 4, "maxParked": 4,
                "pressure": {"lowDiskBytes": 100, "lowMemoryBytes": 200, "sampleIntervalSecs": 5, "maxAgeSecs": 15},
                "routes": [{"role": "work", "provider": "ai-deals", "model": "auto", "providerFundingScope":"billing-main",
                    "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1000, "diskBytes": 2000}}]
            }]
        })
    }

    #[test]
    fn empty_environment_path_fails_closed() {
        assert!(matches!(FleetConfig::load_from_env_value(None), Ok(None)));
        assert!(matches!(
            FleetConfig::load_from_env_value(Some(std::ffi::OsString::new())),
            Err(FleetConfigError::InvalidEnvironmentPath(_))
        ));
    }

    #[test]
    fn loads_exact_project_and_role_route_with_derived_tier_and_charge() {
        let temp = tempdir().expect("temporary root");
        let root = temp.path().join("workspace");
        fs::create_dir(&root).expect("workspace directory");
        let path = temp.path().join("fleet.json");
        fs::write(&path, config(&root).to_string()).expect("config file");
        let parsed = FleetConfig::load(&path).expect("valid fleet config");
        let route = parsed.route_for_role("p1", "work").expect("exact route");
        assert_eq!(route.model_tier(), ModelTier::Auto);
        assert_eq!(
            route.resources(),
            ResourceCharge {
                builds: 1,
                gpu_slots: 1,
                memory_bytes: 1000,
                disk_bytes: 2000
            }
        );
        assert!(parsed.route_for_role("other", "work").is_none());
        assert!(parsed.route_for_role("p1", "triage").is_none());
        assert!(matches!(
            parsed.configured_route_for_role("missing-project", "work"),
            Ok(None)
        ));
        assert!(matches!(
            parsed.configured_route_for_role("p1", "triage"),
            Err(FleetConfigError::MissingRoute)
        ));
        assert_eq!(parsed.policy().global_cap, 4);
        assert_eq!(
            parsed.lanes()[0].pressure().sample_interval,
            Duration::from_secs(5)
        );
    }

    #[test]
    fn maps_exact_factory_work_and_review_roles_to_distinct_tiers() {
        let temp = tempdir().expect("temporary root");
        let root = temp.path().join("workspace");
        fs::create_dir(&root).expect("workspace directory");
        let path = temp.path().join("fleet.json");
        let mut value = config(&root);
        value["lanes"][0]["routes"] = json!([
            {"role": "work", "provider": "ai-deals", "model": "auto", "providerFundingScope":"billing-main",
                "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1000, "diskBytes": 2000}},
            {"role": "review", "provider": "openai-codex", "model": "gpt-6.2-sol", "effort": "low", "providerFundingScope":"billing-review",
                "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1000, "diskBytes": 2000}}
        ]);
        fs::write(&path, value.to_string()).expect("config file");
        let parsed = FleetConfig::load(&path).expect("valid routes");
        assert_eq!(
            parsed
                .route_for_role("p1", "work")
                .map(|route| route.model_tier()),
            Some(ModelTier::Auto)
        );
        assert_eq!(
            parsed
                .route_for_role("p1", "review")
                .map(|route| route.model_tier()),
            Some(ModelTier::SolLow)
        );
    }

    fn tiered(root: &std::path::Path) -> serde_json::Value {
        let mut value = config(root);
        value["policy"]["globalCap"] = json!(100);
        value["lanes"][0]["routes"][0]["escalation"] = json!({
            "afterFailures": 3, "reason": "cheap tries stop helping", "removeWhen": "fewer than 1 in 50 cards escalate",
            "route": {"provider": "openai-codex", "model": "gpt-6.2-sol", "effort": "low",
                "resources": {"builds": 1, "gpuSlots": 0, "memoryBytes": 10, "diskBytes": 20}}
        });
        value["lanes"][0]["routes"][0]["exploration"] = json!({
            "percent": 5, "reason": "notice a better model", "removeWhen": "quarterly replay replaces it",
            "route": {"provider": "openai-codex", "model": "gpt-6.2-sol", "effort": "low",
                "providerFundingScope": "billing-trial",
                "resources": {"builds": 1, "gpuSlots": 0, "memoryBytes": 10, "diskBytes": 20}}
        });
        value
    }

    fn load(
        temp: &std::path::Path,
        value: &serde_json::Value,
    ) -> Result<FleetConfig, FleetConfigError> {
        let path = temp.join("fleet.json");
        fs::write(&path, value.to_string()).expect("config file");
        FleetConfig::load(&path)
    }

    #[test]
    fn funded_workflow_review_requires_an_independent_affordable_mid_route() {
        use crate::fleet_workflow_route::{self, Capability, Independence, Refusal, Request};
        use crate::funding_policy::{FundedRun, FundingPolicy, ProviderRoute};
        use std::time::Instant;
        let temp = tempdir().expect("temporary root");
        let root = temp.path().join("workspace");
        fs::create_dir(&root).expect("workspace directory");
        let mut value = config(&root);
        value["lanes"][0]["routes"] = json!([{
            "role":"review", "provider":"topapi", "model":"gpt-5.6-luna",
            "providerFundingScope":"review-scope",
            "resources":{"builds":1,"gpuSlots":0,"memoryBytes":10,"diskBytes":20}
        }]);
        let fleet = load(temp.path(), &value).expect("fleet config");
        let funding = FundingPolicy::from_json(json!({"entries":[{
            "logicalTurnId":"run", "orgId":"local", "projectId":"p1", "workItemId":"card",
            "provider":"topapi", "model":"gpt-5.6-luna", "credentialScope":"system",
            "providerFundingScope":"review-scope", "limitMicrousd":100, "perCallMaxMicrousd":30,
            "retryPolicy":{"generationCap":2,"reservationMicrousd":40,"retryDelayMs":0}
        }]}).to_string().as_bytes()).expect("funding policy");
        let mid = crate::fleet_identity::ProviderIdentity::new("topapi", "gpt-5.6-luna", None).expect("mid identity");
        let smart = crate::fleet_identity::ProviderIdentity::new("topapi", "gpt-6.2-sol", None).expect("smart identity");
        let now = Instant::now();
        let future = now + Duration::from_secs(1);
        let select = |capability, author, deadline, cost_limit_microusd| fleet_workflow_route::select(
            &fleet, &funding, FundedRun { logical_turn_id:"run", org_id:"local", project_id:"p1", work_item_id:"card" }, "review",
            Request { capability, independence: Independence::IndependentOf(author), deadline, cost_limit_microusd }, now,
            |identity| Some(ProviderRoute { provider:identity.provider(), model:identity.model(), credential_scope:"system", owner:None, endpoint:None }),
        );
        let selected = select(Capability::Review, &smart, future, 100).expect("eligible funded route");
        assert_eq!(selected.deadline, future);
        assert_eq!(selected.route.identity(), &mid);
        assert_eq!(selected.authorization.provider_funding_scope(), "review-scope");
        assert!(matches!(select(Capability::Review, &mid, future, 100), Err(Refusal::Ineligible)));
        assert!(matches!(select(Capability::AuthorContract, &smart, future, 100), Err(Refusal::Ineligible)));
        assert!(matches!(select(Capability::Review, &smart, future, 99), Err(Refusal::Unfunded)));
        assert!(matches!(select(Capability::Review, &smart, now, 100), Err(Refusal::Expired)));
    }

    #[test]
    fn difficulty_selects_the_starting_route_and_early_escalation() {
        use crate::pg::difficulty_routing::Difficulty;
        let temp = tempdir().expect("temporary root");
        let root = temp.path().join("workspace");
        fs::create_dir(&root).expect("workspace directory");
        let parsed = load(temp.path(), &tiered(&root)).expect("tiered config");
        let route = parsed.route_for_role("p1", "work").expect("route");
        assert_eq!(route.choose_for_difficulty("card", 0, Some(Difficulty::Routine)).unwrap().0, RouteTier::Base);
        assert_eq!(route.choose_for_difficulty("card", 0, Some(Difficulty::Moderate)).unwrap().0, RouteTier::Base);
        assert_eq!(route.choose_for_difficulty("card", 1, Some(Difficulty::Moderate)).unwrap().0, RouteTier::Escalated);
        assert!(route.choose_for_difficulty("card", 0, Some(Difficulty::Hard)).is_none());
        let mut smart = tiered(&root);
        smart["lanes"][0]["routes"][0]["stationTier"] = json!("mid");
        smart["lanes"][0]["routes"][0]["exploration"]["route"]["stationTier"] = json!("cheap");
        smart["lanes"][0]["routes"][0]["escalation"]["route"] = json!({
            "provider":"topapi", "model":"gpt-6.2-sol",
            "resources":{"builds":1,"gpuSlots":0,"memoryBytes":10,"diskBytes":20}
        });
        let configured = load(temp.path(), &smart).expect("Smart configured route");
        let route = configured.route_for_role("p1", "work").expect("route");
        let picked = route.choose_for_difficulty("card", 0, Some(Difficulty::Hard))
            .map(|(_, route)| (route.identity().provider().to_owned(), route.model_tier()));
        assert_eq!(picked, Some(("topapi".to_owned(), ModelTier::Smart)));
        let learned = route.choose_for_difficulty("card", 0, Some(Difficulty::Learned(scarlett_types::Tier::Cheap))).expect("explicit cheap route");
        assert_eq!(learned.0, RouteTier::Exploring);
        assert_eq!(learned.1.provider_funding_scope(), "billing-trial");
        assert_eq!(route.choose_for_difficulty("card", 0, Some(Difficulty::Learned(scarlett_types::Tier::Mid))).expect("explicit mid route").0, RouteTier::Base);
    }

    #[test]
    fn a_card_escalates_at_the_limit_and_a_fixed_share_explores() {
        let temp = tempdir().expect("temporary root");
        let root = temp.path().join("workspace");
        fs::create_dir(&root).expect("workspace directory");
        let mut defaults = tiered(&root);
        let tiers = &mut defaults["lanes"][0]["routes"][0];
        for (tier, field) in [("escalation", "afterFailures"), ("exploration", "percent")] {
            tiers[tier].as_object_mut().expect("tier").remove(field);
        }
        let parsed = load(temp.path(), &defaults).expect("tiered config");
        let route = parsed.route_for_role("p1", "work").expect("route");
        let configured = load(temp.path(), &tiered(&root)).expect("explicit limits");
        let explicit = configured.route_for_role("p1", "work").expect("route");
        let cards: Vec<String> = (0..2_000).map(|index| format!("card-{index}")).collect();
        let exploring: Vec<&String> = cards
            .iter()
            .filter(|card| route.choose(card, 0).0 == RouteTier::Exploring)
            .collect();
        assert!((60..=140).contains(&exploring.len()), "{}", exploring.len());
        for card in &cards {
            assert_eq!(route.choose(card, 0).0, explicit.choose(card, 0).0);
            assert_eq!(route.choose(card, 1).0, RouteTier::Base);
            assert_eq!(route.choose(card, 2).0, RouteTier::Base);
            assert_eq!(route.choose(card, 3).0, RouteTier::Escalated);
            assert_eq!(route.choose(card, 9).0, RouteTier::Escalated);
        }
        let (_, escalated) = route.choose("card-1", 3);
        assert_eq!(escalated.identity().model(), "gpt-6.2-sol");
        assert_eq!(escalated.role(), "work");
        assert_eq!(
            escalated.provider_funding_scope(),
            "billing-main:escalation"
        );
        let (_, trial) = route.choose(exploring[0], 0);
        assert_eq!(trial.provider_funding_scope(), "billing-trial");
    }

    #[test]
    fn a_tier_needs_a_limit_a_reason_and_a_model_that_can_start() {
        let temp = tempdir().expect("temporary root");
        let root = temp.path().join("workspace");
        fs::create_dir(&root).expect("workspace directory");
        let refused = |pointer: &str, value: serde_json::Value| {
            let mut changed = tiered(&root);
            *changed.pointer_mut(pointer).expect("known field") = value;
            load(temp.path(), &changed).expect_err(pointer)
        };
        let route = "/lanes/0/routes/0";
        for (field, value) in [
            ("escalation/afterFailures", json!(0)),
            ("escalation/reason", json!(" ")),
            ("escalation/removeWhen", json!("")),
            ("exploration/percent", json!(0)),
            ("exploration/percent", json!(101)),
            ("exploration/reason", json!("")),
            ("exploration/removeWhen", json!("")),
        ] {
            assert!(
                matches!(
                    refused(&format!("{route}/{field}"), value),
                    FleetConfigError::InvalidField(_)
                ),
                "{field}"
            );
        }
        assert!(matches!(
            refused("/policy/globalCap", json!(99)),
            FleetConfigError::UnreachableTier("escalation")
        ));
        assert!(matches!(
            refused(
                &format!("{route}/escalation/route"),
                json!({"provider": "ai-deals", "model": "auto",
                    "resources": {"builds": 1, "gpuSlots": 1, "memoryBytes": 1, "diskBytes": 1}})
            ),
            FleetConfigError::Duplicate("route model")
        ));
    }

    #[test]
    fn preserves_explicit_triage_role_and_rejects_symlinked_config_file() {
        let temp = tempdir().expect("temporary root");
        let root = temp.path().join("workspace");
        fs::create_dir(&root).expect("workspace directory");
        let path = temp.path().join("fleet.json");
        let mut value = config(&root);
        value["lanes"][0]["routes"][0]["role"] = json!("triage");
        fs::write(&path, value.to_string()).expect("config file");
        let parsed = FleetConfig::load(&path).expect("explicit triage role");
        assert!(parsed.route_for_role("p1", "triage").is_some());
        let symlink = temp.path().join("linked.json");
        std::os::unix::fs::symlink(&path, &symlink).expect("config symlink");
        assert!(matches!(
            FleetConfig::load(&symlink),
            Err(FleetConfigError::InvalidPath(_))
        ));
    }

    #[test]
    fn rejects_inactive_duplicate_role_and_null_effort() {
        let temp = tempdir().expect("temporary root");
        let root = temp.path().join("workspace");
        fs::create_dir(&root).expect("workspace directory");
        let path = temp.path().join("fleet.json");
        let mut value = config(&root);
        value["active"] = json!(false);
        fs::write(&path, value.to_string()).expect("config file");
        assert!(matches!(
            FleetConfig::load(&path),
            Err(FleetConfigError::Inactive)
        ));
        let mut value = config(&root);
        let route = value["lanes"][0]["routes"][0].clone();
        value["lanes"][0]["routes"]
            .as_array_mut()
            .expect("routes")
            .push(route);
        fs::write(&path, value.to_string()).expect("config file");
        assert!(matches!(
            FleetConfig::load(&path),
            Err(FleetConfigError::Duplicate("route role"))
        ));
        let mut value = config(&root);
        value["lanes"][0]["routes"][0]["effort"] = serde_json::Value::Null;
        fs::write(&path, value.to_string()).expect("config file");
        assert!(FleetConfig::load(&path).is_err());
    }
}
