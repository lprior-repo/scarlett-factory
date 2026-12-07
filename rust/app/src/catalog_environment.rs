//! Detect how the original was launched, from the launch environment.

use std::env;
use std::path::PathBuf;

use crate::launch_environment;

/// What the original serves from the model catalog, fixed when it boots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CatalogState {
    /// No credentials are configured and no auth file exists: the catalog is empty.
    Uncredentialed,
    /// A gateway key is configured: the bundled gateway catalog is listed as keyed.
    GatewayKey,
    /// A platform deployment is configured: the catalog lists no models.
    Deployment,
    /// The v2 gateway is selected without a key: every model catalog read fails.
    GatewayV2NoKey,
    /// The launch configuration is not answered natively.
    Unavailable,
}

impl CatalogState {
    pub(crate) fn serves_models(self) -> bool {
        self != Self::Unavailable
    }
}

/// The original reads local configuration once at boot and keeps it in memory, so files that
/// appear later do not change what it serves.
pub(crate) fn catalog_state() -> CatalogState {
    if env::args_os().nth(1).is_some() {
        return CatalogState::Unavailable;
    }
    let deployment = launch_environment::var("MASTRA_DEPLOYMENT_ID").is_some();
    let key = launch_environment::var("MASTRA_GATEWAY_API_KEY").is_some();
    let v2 = launch_environment::var("MASTRA_GATEWAY_VERSION").as_deref() == Some("v2");
    match (deployment, key, v2) {
        (true, false, false) => CatalogState::Deployment,
        (false, true, false) => CatalogState::GatewayKey,
        (false, false, true) => CatalogState::GatewayV2NoKey,
        (false, false, false)
            if !launch_environment::dotenv_files_found() && app_data_dir_configured() =>
        {
            CatalogState::Uncredentialed
        }
        _ => CatalogState::Unavailable,
    }
}

fn app_data_dir_configured() -> bool {
    nonempty_env_path("MASTRA_APP_DATA_DIR")
        .or_else(|| nonempty_env_path("XDG_DATA_HOME").map(|path| path.join("mastracode")))
        .or_else(|| nonempty_env_path("HOME").map(|path| path.join(".local/share/mastracode")))
        .is_some()
}

fn nonempty_env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
