use std::collections::BTreeMap;
use std::sync::Arc;

use super::access::PrincipalAccess;
use super::stored_runs::StoredRuns;
use super::vault::{SecretNameLookup, VaultFuture, VaultNameSnapshot};
use super::{
    GithubIntegrationSettings, GithubIntegrationStrategy, LogDestination, ObjectStoreSettings,
    ResourceSampler, ServerApiSettings, ServerArtifactsSettings, ServerAuthSettings,
    ServerHostProcessesSettings, ServerIntegrationsSettings, ServerListenSettings,
    ServerLoggingSettings, ServerNamespace, ServerSandboxProviderSettings, ServerSandboxSettings,
    ServerSchedulerSettings, ServerSettings, ServerStorageSettings, ServerWebSettings,
    SettingsProvider, SlackIntegrationSettings, SystemState,
};
use crate::launch_environment;
use crate::units::ProjectReads;

const LOCAL_SANDBOX: &str = "local";

pub fn state(projects: &ProjectReads) -> SystemState {
    SystemState {
        runs: Arc::new(StoredRuns::new(projects.pool.clone())),
        settings: Arc::new(LaunchSettings {
            github: GithubLaunch::of(projects),
            max_in_flight: projects.dispatch_limits.max_in_flight,
        }),
        vault: Arc::new(LaunchCredentials(launch_credentials(
            projects.github_token.is_some(),
            projects.github_app.is_some(),
        ))),
        resources: Arc::new(ResourceSampler::linux()),
        access: Arc::new(PrincipalAccess::new(projects.pool.clone())),
        started_at: crate::server_process::started_at(),
    }
}

struct LaunchCredentials(VaultNameSnapshot);

impl SecretNameLookup for LaunchCredentials {
    fn snapshot(&self) -> VaultFuture<'_> {
        Box::pin(async move { Ok(self.0.clone()) })
    }
}

fn launch_credentials(token: bool, app: bool) -> VaultNameSnapshot {
    VaultNameSnapshot::from_presence([
        ("GITHUB_TOKEN", token),
        ("GITHUB_APP_PRIVATE_KEY", app),
        (
            "GITHUB_APP_CLIENT_SECRET",
            launch_environment::var("GITHUB_APP_CLIENT_SECRET")
                .is_some_and(|secret| !secret.trim().is_empty()),
        ),
    ])
}

#[derive(Clone)]
struct GithubLaunch {
    enabled: bool,
    app_slug: Option<String>,
}

impl GithubLaunch {
    fn of(projects: &ProjectReads) -> Self {
        Self {
            enabled: projects.github_configured
                || projects.github_token.is_some()
                || projects.github_app.is_some(),
            app_slug: projects.github_app.as_ref().map(|app| app.slug.clone()),
        }
    }

    fn settings(&self) -> GithubIntegrationSettings {
        let app = self.app_slug.is_some();
        let public = |name: &str| {
            launch_environment::var(name).filter(|value| app && !value.trim().is_empty())
        };
        GithubIntegrationSettings {
            enabled: self.enabled,
            strategy: if app {
                GithubIntegrationStrategy::App
            } else {
                GithubIntegrationStrategy::Token
            },
            app_id: public("GITHUB_APP_ID"),
            client_id: public("GITHUB_APP_CLIENT_ID"),
            slug: self.app_slug.clone(),
            webhooks: None,
        }
    }
}

struct LaunchSettings {
    github: GithubLaunch,
    max_in_flight: usize,
}

impl SettingsProvider for LaunchSettings {
    fn settings(&self) -> ServerSettings {
        let root = crate::catalog_environment::app_data_dir().unwrap_or_default();
        let address = crate::server_process::listening()
            .map(|address| address.to_string())
            .unwrap_or_default();
        let url = launch_environment::var("SCARLETT_PUBLIC_URL")
            .and_then(|url| public_origin(&url))
            .unwrap_or_else(|| format!("http://{address}"));
        ServerSettings {
            server: ServerNamespace {
                listen: ServerListenSettings::Tcp { address },
                api: ServerApiSettings::default(),
                web: ServerWebSettings { enabled: true, url },
                auth: ServerAuthSettings::default(),
                sandbox: ServerSandboxSettings {
                    providers: BTreeMap::from([(
                        LOCAL_SANDBOX.to_owned(),
                        ServerSandboxProviderSettings {
                            enabled: true,
                            plugin: None,
                        },
                    )]),
                    host_processes: ServerHostProcessesSettings { enabled: true },
                },
                artifacts: ServerArtifactsSettings {
                    prefix: "artifacts".to_owned(),
                    store: ObjectStoreSettings::Local {
                        root: root.join("artifacts").display().to_string(),
                    },
                },
                storage: ServerStorageSettings {
                    root: root.display().to_string(),
                },
                scheduler: ServerSchedulerSettings {
                    max_concurrent_runs: self.max_in_flight,
                },
                logging: ServerLoggingSettings {
                    level: std::env::var("SCARLETT_LOG").ok(),
                    destination: LogDestination::Stdout,
                },
                integrations: ServerIntegrationsSettings {
                    github: self.github.settings(),
                    slack: SlackIntegrationSettings::default(),
                },
            },
            sandbox_provider: LOCAL_SANDBOX.to_owned(),
        }
    }
}

fn public_origin(configured: &str) -> Option<String> {
    url::Url::parse(configured.trim())
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .map(|url| url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_public_url_never_carries_its_credentials_into_settings() {
        assert_eq!(
            public_origin("https://admin:hunter2@scarlett.example.com/path?token=abc").as_deref(),
            Some("https://scarlett.example.com")
        );
        assert_eq!(public_origin("ftp://files.example"), None);
    }

    #[test]
    fn credential_names_report_presence_and_never_values() {
        let snapshot = launch_credentials(true, false);
        assert!(snapshot.contains_nonblank("GITHUB_TOKEN"));
        assert!(!snapshot.contains_nonblank("GITHUB_APP_PRIVATE_KEY"));
    }
}
