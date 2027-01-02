use dioxus::prelude::*;

mod artifacts;
pub mod client;
mod events;
mod files;
mod logs;
pub mod model;
mod settings;
mod shell;
mod source;
pub mod stream;

pub use artifacts::ArtifactsScreen;
pub use events::EventsScreen;
pub use files::FilesScreen;
pub use logs::LogsScreen;
pub use settings::SettingsScreen;
pub use shell::ScreenContext;
pub use source::SourceScreen;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScreenKind {
    Files,
    Artifacts,
    Logs,
    Events,
    Source,
    Settings,
}

impl ScreenKind {
    pub const ALL: [Self; 6] = [
        Self::Files,
        Self::Artifacts,
        Self::Logs,
        Self::Events,
        Self::Source,
        Self::Settings,
    ];

    pub fn path(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Artifacts => "artifacts",
            Self::Logs => "logs",
            Self::Events => "events",
            Self::Source => "source",
            Self::Settings => "settings",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Files => "Files Changed",
            Self::Artifacts => "Artifacts",
            Self::Logs => "Run Logs",
            Self::Events => "Run Events",
            Self::Source => "Workflow Source",
            Self::Settings => "Run Settings",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Registration {
    pub kind: ScreenKind,
    pub path: &'static str,
    pub title: &'static str,
}

pub const REGISTRATIONS: [Registration; 6] = [
    Registration {
        kind: ScreenKind::Files,
        path: "files",
        title: "Files Changed",
    },
    Registration {
        kind: ScreenKind::Artifacts,
        path: "artifacts",
        title: "Artifacts",
    },
    Registration {
        kind: ScreenKind::Logs,
        path: "logs",
        title: "Run Logs",
    },
    Registration {
        kind: ScreenKind::Events,
        path: "events",
        title: "Run Events",
    },
    Registration {
        kind: ScreenKind::Source,
        path: "source",
        title: "Workflow Source",
    },
    Registration {
        kind: ScreenKind::Settings,
        path: "settings",
        title: "Run Settings",
    },
];

pub fn registration(kind: ScreenKind) -> Registration {
    REGISTRATIONS
        .into_iter()
        .find(|registration| registration.kind == kind)
        .expect("every screen has a registration")
}

pub fn render(kind: ScreenKind, context: ScreenContext) -> Element {
    match kind {
        ScreenKind::Files => rsx! { FilesScreen { context } },
        ScreenKind::Artifacts => rsx! { ArtifactsScreen { context } },
        ScreenKind::Logs => rsx! { LogsScreen { context } },
        ScreenKind::Events => rsx! { EventsScreen { context } },
        ScreenKind::Source => rsx! { SourceScreen { context } },
        ScreenKind::Settings => rsx! { SettingsScreen { context } },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_six_registrations_generate_navigation_paths_for_real_project_and_run_ids() {
        let context = shell::ScreenContext::new(
            "factory one".to_owned(),
            "run/1".to_owned(),
            client::Api::new("factory one".to_owned()),
        );
        let paths = ScreenKind::ALL.map(|kind| {
            let registration = registration(kind);
            assert_eq!(registration.path, kind.path());
            context.path(registration.path)
        });
        assert_eq!(
            paths,
            [
                "/dioxus/factories/factory%20one/runs/run%2F1/files",
                "/dioxus/factories/factory%20one/runs/run%2F1/artifacts",
                "/dioxus/factories/factory%20one/runs/run%2F1/logs",
                "/dioxus/factories/factory%20one/runs/run%2F1/events",
                "/dioxus/factories/factory%20one/runs/run%2F1/source",
                "/dioxus/factories/factory%20one/runs/run%2F1/settings",
            ]
        );
    }

    #[test]
    fn evidence_nav_targets_stay_inside_the_app_for_special_ids() {
        use std::str::FromStr;

        let context = shell::ScreenContext::new(
            "factory one".to_owned(),
            "run/1".to_owned(),
            client::Api::new("factory one".to_owned()),
        );
        for tab in [None].into_iter().chain(shell::TABS.map(Some)) {
            let route = shell::evidence_route(&context, tab);
            let target: NavigationTarget = route.clone().into();
            let NavigationTarget::Internal(path) = target else {
                panic!("evidence link for {route:?} must stay an in-app route");
            };
            assert!(path.starts_with("/factories/factory%20one/runs/run/1/"), "{path}");
            let parsed = crate::routes::Route::from_str(&path)
                .unwrap_or_else(|error| panic!("{path} should parse: {error}"));
            assert_eq!(parsed, route, "evidence link for {route:?}");
        }
    }
}
