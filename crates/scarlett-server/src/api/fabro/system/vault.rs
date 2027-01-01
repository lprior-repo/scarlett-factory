use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;

use crate::api::fabro::system::settings::{
    GithubIntegrationSettings, GithubIntegrationStrategy, SlackIntegrationSettings,
};
use crate::api::fabro::system::{SystemError, SystemIntegrationStatus};

pub trait SecretNameLookup: Send + Sync {
    fn snapshot(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<VaultNameSnapshot, SystemError>> + Send + '_>>;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VaultNameSnapshot {
    nonblank_names: BTreeSet<String>,
}

impl VaultNameSnapshot {
    pub fn from_names(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            nonblank_names: names
                .into_iter()
                .map(Into::into)
                .filter(|name: &String| !name.trim().is_empty())
                .collect(),
        }
    }

    pub fn from_presence(entries: impl IntoIterator<Item = (impl Into<String>, bool)>) -> Self {
        Self {
            nonblank_names: entries
                .into_iter()
                .filter_map(|(name, nonblank)| nonblank.then(|| name.into()))
                .collect(),
        }
    }

    pub fn contains_nonblank(&self, name: &str) -> bool {
        self.nonblank_names.contains(name)
    }
}

pub struct VaultNameLookup {
    snapshot: Result<VaultNameSnapshot, String>,
}

impl Default for VaultNameLookup {
    fn default() -> Self {
        Self {
            snapshot: Ok(VaultNameSnapshot::default()),
        }
    }
}

impl VaultNameLookup {
    pub fn from_names(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            snapshot: Ok(VaultNameSnapshot::from_names(names)),
        }
    }

    pub fn from_presence(entries: impl IntoIterator<Item = (impl Into<String>, bool)>) -> Self {
        Self {
            snapshot: Ok(VaultNameSnapshot::from_presence(entries)),
        }
    }

    pub fn failing(message: impl Into<String>) -> Self {
        Self {
            snapshot: Err(message.into()),
        }
    }
}

impl SecretNameLookup for VaultNameLookup {
    fn snapshot(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<VaultNameSnapshot, SystemError>> + Send + '_>> {
        Box::pin(async move { self.snapshot.clone().map_err(SystemError::Vault) })
    }
}

pub fn github_status(
    settings: &GithubIntegrationSettings,
    vault: &VaultNameSnapshot,
) -> SystemIntegrationStatus {
    let mut metadata = BTreeMap::new();
    metadata.insert(
        "strategy".to_owned(),
        match settings.strategy {
            GithubIntegrationStrategy::Token => "token",
            GithubIntegrationStrategy::App => "app",
        }
        .to_owned(),
    );
    if let Some(slug) = &settings.slug {
        metadata.insert("slug".to_owned(), slug.clone());
    }
    if let Some(app_id) = &settings.app_id {
        metadata.insert("app_id".to_owned(), app_id.clone());
    }
    if !settings.enabled {
        return status("github", false, false, "disabled", Vec::new(), metadata);
    }
    let mut missing_credentials = Vec::new();
    match settings.strategy {
        GithubIntegrationStrategy::Token => {
            if !vault.contains_nonblank("GITHUB_TOKEN") {
                missing_credentials.push("GITHUB_TOKEN".to_owned());
            }
        }
        GithubIntegrationStrategy::App => {
            if settings.app_id.is_none() {
                missing_credentials.push("server.integrations.github.app_id".to_owned());
            }
            if settings.client_id.is_none() {
                missing_credentials.push("server.integrations.github.client_id".to_owned());
            }
            for name in ["GITHUB_APP_CLIENT_SECRET", "GITHUB_APP_PRIVATE_KEY"] {
                if !vault.contains_nonblank(name) {
                    missing_credentials.push(name.to_owned());
                }
            }
        }
    }
    missing_credentials.sort();
    let configured = missing_credentials.is_empty();
    status(
        "github",
        true,
        configured,
        if configured {
            "configured"
        } else {
            "missing_credentials"
        },
        missing_credentials,
        metadata,
    )
}

pub fn slack_status(
    settings: &SlackIntegrationSettings,
    vault: &VaultNameSnapshot,
) -> SystemIntegrationStatus {
    let mut metadata = BTreeMap::new();
    if let Some(channel) = &settings.default_channel {
        metadata.insert("default_channel".to_owned(), channel.clone());
    }
    if !settings.enabled {
        return status("slack", false, false, "disabled", Vec::new(), metadata);
    }
    let mut missing_credentials = ["FABRO_SLACK_APP_TOKEN", "FABRO_SLACK_BOT_TOKEN"]
        .into_iter()
        .filter(|name| !vault.contains_nonblank(name))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    missing_credentials.sort();
    let configured = missing_credentials.is_empty();
    status(
        "slack",
        true,
        configured,
        if configured {
            "configured"
        } else {
            "missing_credentials"
        },
        missing_credentials,
        metadata,
    )
}

fn status(
    provider: &'static str,
    enabled: bool,
    configured: bool,
    state: &'static str,
    missing_credentials: Vec<String>,
    metadata: BTreeMap<String, String>,
) -> SystemIntegrationStatus {
    SystemIntegrationStatus {
        provider,
        enabled,
        configured,
        status: state,
        missing_credentials,
        connection: None,
        metadata,
    }
}
