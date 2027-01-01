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
    V2Settings,
    MastraSettings,
    MastraResources,
}

impl ScreenKind {
    pub const ALL: [Self; 12] = [
        Self::SettingsIndex,
        Self::Server,
        Self::Models,
        Self::Integrations,
        Self::Sandboxes,
        Self::Security,
        Self::Storage,
        Self::Monitoring,
        Self::LiveEvents,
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

pub const SCREENS: [ScreenDescriptor; 12] = [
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
    pub can_read_server_settings: bool,
    pub can_test_models: bool,
    pub visible_run_ids: Vec<String>,
}

impl AccessContext {
    pub fn project(project_id: impl Into<String>) -> Self {
        Self {
            authenticated: true,
            project_id: Some(project_id.into()),
            can_read_project: true,
            can_read_server_settings: true,
            can_test_models: false,
            visible_run_ids: Vec::new(),
        }
    }

    pub fn authorize(&self, kind: ScreenKind) -> Result<(), Element> {
        if !self.authenticated {
            return Err(
                rsx! { section { role: "alert", h1 { "Not signed in" }, p { "Sign in to view this settings section." } } },
            );
        }
        if matches!(
            kind,
            ScreenKind::V2Settings | ScreenKind::MastraSettings | ScreenKind::MastraResources
        ) {
            return Ok(());
        }
        let Some(project_id) = self.project_id.as_deref().filter(|_| self.can_read_project) else {
            return Err(
                rsx! { section { role: "alert", h1 { "Forbidden" }, p { "Choose a project you can access." } } },
            );
        };
        if self.can_read_server_settings
            || matches!(kind, ScreenKind::SettingsIndex | ScreenKind::Models)
        {
            let _ = project_id;
            return Ok(());
        }
        Err(
            rsx! { section { role: "alert", h1 { "Forbidden" }, p { "You cannot read server settings for this project." } } },
        )
    }
}

#[derive(Clone)]
pub struct Registration {
    pub screens: &'static [ScreenDescriptor; 12],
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

pub fn screen(registration: Registration, kind: ScreenKind, access: AccessContext) -> Element {
    if let Err(element) = access.authorize(kind) {
        return element;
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
        ScreenKind::V2Settings => platform::v2_settings_placeholder(),
        ScreenKind::MastraSettings => studio::mastra_settings_screen(),
        ScreenKind::MastraResources => studio::resources_screen(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_has_twelve_screens_and_upstream_paths() {
        assert_eq!(SCREENS.len(), 12);
        assert_eq!(ScreenKind::ALL.len(), 12);
        assert!(
            SCREENS
                .iter()
                .any(|screen| screen.path == "/settings/live-events")
        );
        assert!(SCREENS.iter().any(|screen| screen.path == "/v2/#settings"));
        assert!(SCREENS.iter().any(|screen| screen.path == "/resources"));
    }

    #[test]
    fn project_isolation_is_required_for_platform_screens() {
        let anonymous = AccessContext {
            authenticated: false,
            ..AccessContext::project("p")
        };
        assert!(anonymous.authorize(ScreenKind::Server).is_err());
        let foreign = AccessContext {
            can_read_project: false,
            ..AccessContext::project("p")
        };
        assert!(foreign.authorize(ScreenKind::Storage).is_err());
        assert!(
            AccessContext::project("p")
                .authorize(ScreenKind::Server)
                .is_ok()
        );
    }
}
