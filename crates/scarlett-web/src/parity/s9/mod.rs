pub mod api;
pub mod components;
pub mod format;
pub mod live;
pub mod platform;
pub mod stream;
pub mod studio;

use std::sync::Arc;

use dioxus::prelude::*;

pub use api::{ClientError, HttpPlatformClient, PlatformClient};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScreenKind {
    SettingsIndex,
    Server,
    Models,
    Integrations,
    Sandboxes,
    Security,
    Storage,
    Monitoring,
    LiveEvents,
    Environments,
    Mcps,
    Variables,
    Secrets,
    V2Settings,
    MastraSettings,
    MastraResources,
}

impl ScreenKind {
    pub const ALL: [Self; 16] = [
        Self::SettingsIndex,
        Self::Server,
        Self::Models,
        Self::Integrations,
        Self::Sandboxes,
        Self::Security,
        Self::Storage,
        Self::Monitoring,
        Self::LiveEvents,
        Self::Environments,
        Self::Mcps,
        Self::Variables,
        Self::Secrets,
        Self::V2Settings,
        Self::MastraSettings,
        Self::MastraResources,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::SettingsIndex | Self::V2Settings | Self::MastraSettings => "Settings",
            Self::Server => "Server",
            Self::Models => "Models",
            Self::Integrations => "Integrations",
            Self::Sandboxes => "Sandboxes",
            Self::Security => "Security",
            Self::Storage => "Storage",
            Self::Monitoring => "Monitoring",
            Self::LiveEvents => "Live Events",
            Self::Environments => "Environments",
            Self::Mcps => "MCP servers",
            Self::Variables => "Variables",
            Self::Secrets => "Secrets",
            Self::MastraResources => "Resources",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenDescriptor {
    pub kind: ScreenKind,
    pub path: &'static str,
    pub title: &'static str,
    pub family: ScreenFamily,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenFamily {
    Platform,
    V2,
    Mastra,
}

pub const SCREENS: [ScreenDescriptor; 16] = [
    ScreenDescriptor {
        kind: ScreenKind::SettingsIndex,
        path: "/settings",
        title: "Settings — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::Server,
        path: "/settings/server",
        title: "Server settings — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::Models,
        path: "/settings/models",
        title: "Models — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::Integrations,
        path: "/settings/integrations",
        title: "Integrations — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::Sandboxes,
        path: "/settings/sandboxes",
        title: "Sandboxes — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::Security,
        path: "/settings/security",
        title: "Security — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::Storage,
        path: "/settings/storage",
        title: "Storage — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::Monitoring,
        path: "/settings/monitoring",
        title: "Monitoring — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::LiveEvents,
        path: "/settings/live-events",
        title: "Live Events — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::Environments,
        path: "/settings/environments",
        title: "Environments — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::Mcps,
        path: "/settings/mcps",
        title: "MCP servers — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::Variables,
        path: "/settings/variables",
        title: "Variables — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::Secrets,
        path: "/settings/secrets",
        title: "Secrets — Fabro",
        family: ScreenFamily::Platform,
    },
    ScreenDescriptor {
        kind: ScreenKind::V2Settings,
        path: "/v2/#settings",
        title: "Settings",
        family: ScreenFamily::V2,
    },
    ScreenDescriptor {
        kind: ScreenKind::MastraSettings,
        path: "/settings",
        title: "Settings",
        family: ScreenFamily::Mastra,
    },
    ScreenDescriptor {
        kind: ScreenKind::MastraResources,
        path: "/resources",
        title: "Resources",
        family: ScreenFamily::Mastra,
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessContext {
    pub authenticated: bool,
    pub project_id: Option<String>,
    pub can_read_project: bool,
    pub visible_run_ids: Vec<String>,
}

impl AccessContext {
    pub fn from_probe(project_id: &str, probe: api::AccessProbe) -> Self {
        Self {
            authenticated: probe.authenticated,
            project_id: Some(project_id.to_owned()),
            can_read_project: probe.project_listed && probe.project_readable,
            visible_run_ids: Vec::new(),
        }
    }

    pub fn authorize(&self, kind: ScreenKind) -> Result<(), AccessRefusal> {
        if !self.authenticated {
            return Err(AccessRefusal::SignIn);
        }
        if matches!(
            kind,
            ScreenKind::V2Settings | ScreenKind::MastraSettings | ScreenKind::MastraResources
        ) {
            return Ok(());
        }
        let project_id = self.project_id.as_deref().unwrap_or("");
        if project_id.is_empty() || !self.can_read_project {
            return Err(AccessRefusal::UnknownProject {
                project_id: project_id.to_owned(),
            });
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccessRefusal {
    SignIn,
    UnknownProject { project_id: String },
}

impl AccessRefusal {
    pub fn render(&self, kind: ScreenKind) -> Element {
        match self {
            Self::SignIn => rsx! {
                section { class: "s9-access-refusal", role: "alert",
                    h1 { "Not signed in" }
                    p { "Sign in to view this settings section." }
                }
            },
            Self::UnknownProject { project_id } => rsx! {
                section { class: "s9-access-refusal", role: "alert",
                    h1 { "Project not available" }
                    p { "The server did not list project “{project_id}” for this session, so {kind.title()} settings cannot be opened for it." }
                }
            },
        }
    }
}

#[derive(Clone)]
pub struct Registration {
    pub screens: &'static [ScreenDescriptor; 16],
    pub client: Arc<dyn PlatformClient>,
    pub events: Arc<dyn stream::EventStreamClient>,
}

pub fn registration(
    client: Arc<dyn PlatformClient>,
    events: Arc<dyn stream::EventStreamClient>,
) -> Registration {
    Registration {
        screens: &SCREENS,
        client,
        events,
    }
}

#[component]
pub fn S9Page(project_id: String, kind: ScreenKind) -> Element {
    let resource_project_id = project_id.clone();
    let mut access = use_resource(move || {
        let project_id = resource_project_id.clone();
        async move { HttpPlatformClient.access(&project_id).await }
    });
    match &*access.read() {
        Some(Ok(probe)) => {
            let registration = registration(
                Arc::new(HttpPlatformClient),
                Arc::new(stream::HttpEventStreamClient),
            );
            let context = AccessContext::from_probe(&project_id, *probe);
            screen(registration, kind, context)
        }
        Some(Err(error)) => components::error_notice(
            error,
            EventHandler::new(move |()| access.restart()),
            false,
        ),
        None => rsx! {
            main { class: "s9-loading", role: "status",
                p { "Checking your access to {kind.title()} settings…" }
            }
        },
    }
}

pub fn screen(registration: Registration, kind: ScreenKind, access: AccessContext) -> Element {
    if let Err(refusal) = access.authorize(kind) {
        return refusal.render(kind);
    }
    match kind {
        ScreenKind::SettingsIndex => platform::settings_index(access),
        ScreenKind::Server => platform::server_screen(registration.client, access),
        ScreenKind::Models => platform::models_screen(registration.client, access),
        ScreenKind::Integrations => platform::integrations_screen(registration.client, access),
        ScreenKind::Sandboxes => platform::sandboxes_screen(registration.client, access),
        ScreenKind::Security => platform::security_screen(registration.client, access),
        ScreenKind::Storage => platform::storage_screen(registration.client, access),
        ScreenKind::Monitoring => platform::monitoring_screen(registration.client, access),
        ScreenKind::LiveEvents => platform::live_events_screen(registration.events, access),
        ScreenKind::Environments
        | ScreenKind::Mcps
        | ScreenKind::Variables
        | ScreenKind::Secrets => platform::unimplemented_screen(kind, access),
        ScreenKind::V2Settings => platform::v2_settings_placeholder(),
        ScreenKind::MastraSettings => studio::mastra_settings_screen(),
        ScreenKind::MastraResources => studio::resources_screen(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_has_sixteen_screens_and_upstream_paths() {
        assert_eq!(SCREENS.len(), 16);
        assert_eq!(ScreenKind::ALL.len(), 16);
        assert_eq!(
            SCREENS.iter().map(|screen| screen.kind).collect::<Vec<_>>(),
            ScreenKind::ALL,
            "every advertised screen has a descriptor"
        );
        assert!(
            SCREENS
                .iter()
                .any(|screen| screen.path == "/settings/live-events")
        );
        assert!(SCREENS.iter().any(|screen| screen.path == "/v2/#settings"));
        assert!(SCREENS.iter().any(|screen| screen.path == "/resources"));
    }

    fn probe() -> api::AccessProbe {
        api::AccessProbe {
            authenticated: true,
            project_listed: true,
            project_readable: true,
        }
    }

    #[test]
    fn access_is_derived_from_server_facts_and_fails_closed() {
        let granted = AccessContext::from_probe("p", probe());
        assert!(granted.authorize(ScreenKind::Server).is_ok());
        assert!(granted.authorize(ScreenKind::SettingsIndex).is_ok());

        let anonymous = AccessContext::from_probe(
            "p",
            api::AccessProbe {
                authenticated: false,
                ..probe()
            },
        );
        assert_eq!(
            anonymous.authorize(ScreenKind::Server),
            Err(AccessRefusal::SignIn)
        );

        let unlisted = AccessContext::from_probe(
            "other",
            api::AccessProbe {
                project_listed: false,
                project_readable: false,
                ..probe()
            },
        );
        assert_eq!(
            unlisted.authorize(ScreenKind::Storage),
            Err(AccessRefusal::UnknownProject {
                project_id: "other".into()
            })
        );

        let unreadable = AccessContext::from_probe(
            "p",
            api::AccessProbe {
                project_readable: false,
                ..probe()
            },
        );
        assert_eq!(
            unreadable.authorize(ScreenKind::Models),
            Err(AccessRefusal::UnknownProject {
                project_id: "p".into()
            })
        );
        assert_eq!(
            unreadable.authorize(ScreenKind::V2Settings),
            Ok(()),
            "Mastra and v2 screens carry no server settings"
        );
    }
}
