use dioxus::prelude::*;

mod artifacts;
pub mod client;
mod events;
mod files;
mod logs;
pub mod model;
mod settings;
mod shell;
pub mod stream;

pub use artifacts::ArtifactsScreen;
pub use events::EventsScreen;
pub use files::FilesScreen;
pub use logs::LogsScreen;
pub use settings::SettingsScreen;
pub use shell::ScreenContext;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScreenKind {
    Files,
    Artifacts,
    Logs,
    Events,
    Settings,
}

impl ScreenKind {
    pub const ALL: [Self; 5] = [
        Self::Files,
        Self::Artifacts,
        Self::Logs,
        Self::Events,
        Self::Settings,
    ];

    pub const fn path(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Artifacts => "artifacts",
            Self::Logs => "logs",
            Self::Events => "events",
            Self::Settings => "settings",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Files => "Files Changed",
            Self::Artifacts => "Artifacts",
            Self::Logs => "Run Logs",
            Self::Events => "Run Events",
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

pub const REGISTRATIONS: [Registration; 5] = [
    registration(ScreenKind::Files),
    registration(ScreenKind::Artifacts),
    registration(ScreenKind::Logs),
    registration(ScreenKind::Events),
    registration(ScreenKind::Settings),
];

pub const fn registration(kind: ScreenKind) -> Registration {
    Registration { kind, path: kind.path(), title: kind.title() }
}

pub fn render(kind: ScreenKind, context: ScreenContext) -> Element {
    match kind {
        ScreenKind::Files => rsx! { FilesScreen { context } },
        ScreenKind::Artifacts => rsx! { ArtifactsScreen { context } },
        ScreenKind::Logs => rsx! { LogsScreen { context } },
        ScreenKind::Events => rsx! { EventsScreen { context } },
        ScreenKind::Settings => rsx! { SettingsScreen { context } },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_five_registrations_generate_navigation_paths_for_real_project_and_run_ids() {
        let context = shell::ScreenContext::new(
            "factory one".to_owned(),
            "run/1".to_owned(),
            client::Api::new("factory one".to_owned()),
        );
        assert_eq!(REGISTRATIONS.map(|entry| entry.kind), ScreenKind::ALL);
        let paths = REGISTRATIONS.map(|entry| context.path(entry.path));
        assert_eq!(
            paths,
            [
                "/dioxus/factories/factory%20one/runs/run%2F1/files",
                "/dioxus/factories/factory%20one/runs/run%2F1/artifacts",
                "/dioxus/factories/factory%20one/runs/run%2F1/logs",
                "/dioxus/factories/factory%20one/runs/run%2F1/events",
                "/dioxus/factories/factory%20one/runs/run%2F1/settings",
            ]
        );
    }

    #[test]
    fn evidence_nav_targets_stay_inside_the_app_for_special_ids() -> Result<(), String> {
        use crate::routes::Route;
        use shell::EvidenceTab;

        let context = shell::ScreenContext::new(
            "factory one".to_owned(),
            "run/1%2F".to_owned(),
            client::Api::new("factory one".to_owned()),
        );
        for tab in [None].into_iter().chain(shell::TABS.map(Some)) {
            let path = shell::evidence_route(&context, tab);
            assert!(path.starts_with("/factories/factory%20one/runs/run%2F1%252F/"), "{path}");
            let parsed = path.parse::<Route>().map_err(|error| format!("{path}: {error:?}"))?;
            let (project_id, run_id) = match (tab, parsed) {
                (None, Route::RunFiles { project_id, run_id, scope: None, commit: None })
                | (Some(EvidenceTab::Artifacts), Route::RunArtifacts { project_id, run_id })
                | (Some(EvidenceTab::Logs), Route::RunLogs { project_id, run_id })
                | (Some(EvidenceTab::Events), Route::RunEvents { project_id, run_id, view: None })
                | (Some(EvidenceTab::Settings), Route::RunSettings { project_id, run_id, view: None }) => (project_id, run_id),
                (tab, parsed) => return Err(format!("evidence link for {tab:?} parsed as {parsed:?}")),
            };
            assert_eq!(project_id, context.project_id);
            assert_eq!(run_id, context.run_id);
        }
        Ok(())
    }
}
