pub mod actions;
pub mod api;
pub mod common;
pub mod environment_form;
pub mod environment_screens;
pub mod environments;
pub mod forms;
pub mod loader;
pub mod mcp_form;
pub mod mcp_screens;
pub mod mcps;
pub mod secrets;
pub mod variables;

pub use api::{Client, HttpSettingsClient, SettingsClient};
pub use environment_screens::{EnvironmentEditScreen, EnvironmentNewScreen};
pub use environments::EnvironmentsScreen;
pub use forms::{SecretForm, VariableForm};
pub use mcp_form::McpServerForm;
pub use mcp_screens::{McpEditScreen, McpNewScreen};
pub use mcps::McpsScreen;
pub use secrets::{SecretNewScreen, SecretsScreen};
pub use variables::{VariableEditScreen, VariableNewScreen, VariablesScreen};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Environments,
    Mcps,
    Variables,
    Secrets,
}

impl Section {
    pub const ALL: [Self; 4] = [
        Self::Environments,
        Self::Mcps,
        Self::Variables,
        Self::Secrets,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Environments => "environments",
            Self::Mcps => "mcps",
            Self::Variables => "variables",
            Self::Secrets => "secrets",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Environments => "Environments",
            Self::Mcps => "MCP servers",
            Self::Variables => "Variables",
            Self::Secrets => "Secrets",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Environments => "Runtime definitions selected by workflow runs.",
            Self::Mcps => "Stored tool providers workflows can enable.",
            Self::Variables => "Non-sensitive values available through variable interpolation.",
            Self::Secrets => "Write-only credentials available to workflow runs.",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|section| section.key() == value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteMeta {
    pub name: &'static str,
    pub path: &'static str,
    pub section: Section,
}

pub const ROUTES: [RouteMeta; 11] = [
    RouteMeta {
        name: "environments",
        path: "/factories/:project_id/settings/environments",
        section: Section::Environments,
    },
    RouteMeta {
        name: "environment-new",
        path: "/factories/:project_id/settings/environments/new",
        section: Section::Environments,
    },
    RouteMeta {
        name: "environment-edit",
        path: "/factories/:project_id/settings/environments/:id/edit",
        section: Section::Environments,
    },
    RouteMeta {
        name: "mcps",
        path: "/factories/:project_id/settings/mcps",
        section: Section::Mcps,
    },
    RouteMeta {
        name: "mcp-new",
        path: "/factories/:project_id/settings/mcps/new",
        section: Section::Mcps,
    },
    RouteMeta {
        name: "mcp-edit",
        path: "/factories/:project_id/settings/mcps/:id/edit",
        section: Section::Mcps,
    },
    RouteMeta {
        name: "variables",
        path: "/factories/:project_id/settings/variables",
        section: Section::Variables,
    },
    RouteMeta {
        name: "variable-new",
        path: "/factories/:project_id/settings/variables/new",
        section: Section::Variables,
    },
    RouteMeta {
        name: "variable-edit",
        path: "/factories/:project_id/settings/variables/:name/edit",
        section: Section::Variables,
    },
    RouteMeta {
        name: "secrets",
        path: "/factories/:project_id/settings/secrets",
        section: Section::Secrets,
    },
    RouteMeta {
        name: "secret-new",
        path: "/factories/:project_id/settings/secrets/new",
        section: Section::Secrets,
    },
];

#[derive(Clone)]
pub struct Registration {
    pub sections: [Section; 4],
    pub routes: &'static [RouteMeta; 11],
}

pub fn registration() -> Registration {
    Registration {
        sections: Section::ALL,
        routes: &ROUTES,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_has_four_sections_and_eleven_screens() {
        let registration = registration();
        assert_eq!(registration.sections.len(), 4);
        assert_eq!(registration.routes.len(), 11);
        assert_eq!(Section::parse("mcps"), Some(Section::Mcps));
        assert_eq!(Section::parse("environment"), None);
    }

    #[test]
    fn route_metadata_has_no_detail_routes() {
        assert!(
            !ROUTES
                .iter()
                .any(|route| route.name == "environment-detail")
        );
        assert!(!ROUTES.iter().any(|route| route.name == "secret-edit"));
    }
}
