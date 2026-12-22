use std::env;
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use velvet_fleet_config::{
    parse_json, validate_config_path, FleetConfig as SharedFleetConfig, Lane as SharedLane,
    Publication as SharedPublication, ValidationOptions,
};

pub type Lane = SharedLane<u16, usize>;
pub type Publication = SharedPublication;

#[derive(Deserialize)]
#[serde(transparent)]
pub struct FleetConfig(SharedFleetConfig<u16, usize>);

impl FleetConfig {
    pub async fn from_env() -> Result<Option<Self>> {
        let Some(path) = env::var_os("SCARLETT_FLEET_CONFIG") else {
            return Ok(None);
        };
        let path = PathBuf::from(path);
        validate_config_path(&path).map_err(anyhow::Error::from)?;
        let metadata = tokio::fs::symlink_metadata(&path)
            .await
            .with_context(|| format!("read fleet config metadata {}", path.display()))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(anyhow!("fleet config must be a regular, non-symlink file"));
        }
        if metadata.len() > velvet_fleet_config::MAX_CONFIG_BYTES {
            return Err(anyhow!("fleet config exceeds {} bytes", velvet_fleet_config::MAX_CONFIG_BYTES));
        }
        let mut file = tokio::fs::File::open(&path)
            .await
            .with_context(|| format!("read fleet config {}", path.display()))?;
        let mut contents = Vec::new();
        file.take(velvet_fleet_config::MAX_CONFIG_BYTES + 1)
            .read_to_end(&mut contents)
            .await
            .with_context(|| format!("read fleet config {}", path.display()))?;
        if u64::try_from(contents.len()).map_or(true, |size| size > velvet_fleet_config::MAX_CONFIG_BYTES) {
            return Err(anyhow!("fleet config exceeds {} bytes", velvet_fleet_config::MAX_CONFIG_BYTES));
        }
        let config = parse_json::<u16, usize>(&contents, ValidationOptions::MERGE)
            .with_context(|| format!("decode fleet config {}", path.display()))?;
        Ok(Some(Self(config)))
    }

    pub fn validate(&self) -> Result<()> {
        self.0.validate(ValidationOptions::MERGE).map_err(Into::into)
    }

    pub fn lanes(&self) -> &[Lane] {
        self.0.lanes()
    }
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
