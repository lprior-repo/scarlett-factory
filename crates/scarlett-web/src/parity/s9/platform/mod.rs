mod administration;
mod catalog;
mod live_events;
mod overview;

pub use administration::{
    integrations_screen, monitoring_screen, sandboxes_screen, security_screen, server_screen,
    storage_screen,
};
pub use catalog::models_screen;
pub use live_events::live_events_screen;
pub use overview::{settings_index, v2_settings_placeholder};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NavItem {
    pub name: &'static str,
    pub href: &'static str,
    pub description: &'static str,
}

const PROJECT_SETTINGS: [&str; 4] = ["environments", "mcps", "variables", "secrets"];

pub(crate) fn is_project_settings(section: &str) -> bool {
    PROJECT_SETTINGS.contains(&section)
}

pub(crate) const WEB_BASE: &str = "/dioxus";

impl NavItem {
    pub fn section(&self) -> &str {
        self.href.trim_start_matches("/settings/")
    }

    pub fn target(&self, project_id: &str) -> crate::Route {
        let section = self.section().to_owned();
        if project_id.is_empty() {
            crate::Route::GlobalSettings { section }
        } else if is_project_settings(&section) {
            crate::Route::Settings {
                project_id: project_id.to_owned(),
                section,
            }
        } else {
            crate::Route::PlatformSettingsSection {
                project_id: project_id.to_owned(),
                section,
            }
        }
    }

    pub fn route(&self, project_id: &str) -> String {
        let route = self.target(project_id);
        let path = route.to_string();
        format!("{WEB_BASE}{path}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NavSection {
    pub key: &'static str,
    pub label: &'static str,
    pub items: &'static [NavItem],
}

pub const GENERAL: &[NavItem] = &[
    NavItem {
        name: "Models",
        href: "/settings/models",
        description: "LLM providers and credentials.",
    },
    NavItem {
        name: "Integrations",
        href: "/settings/integrations",
        description: "Slack, GitHub, and other services.",
    },
    NavItem {
        name: "Sandboxes",
        href: "/settings/sandboxes",
        description: "Where workflow stages execute.",
    },
];
pub const WORKFLOWS: &[NavItem] = &[
    NavItem {
        name: "Environments",
        href: "/settings/environments",
        description: "Server-managed runtime definitions for runs.",
    },
    NavItem {
        name: "MCP servers",
        href: "/settings/mcps",
        description: "Server-managed MCP servers you can enable by name in workflows.",
    },
    NavItem {
        name: "Variables",
        href: "/settings/variables",
        description: "Non-sensitive values for run config interpolation.",
    },
    NavItem {
        name: "Secrets",
        href: "/settings/secrets",
        description: "Write-only values for workflow runs.",
    },
];
pub const ADMINISTRATION: &[NavItem] = &[
    NavItem {
        name: "Server",
        href: "/settings/server",
        description: "URLs, listen address, scheduler.",
    },
    NavItem {
        name: "Security",
        href: "/settings/security",
        description: "Authentication methods and access.",
    },
    NavItem {
        name: "Storage",
        href: "/settings/storage",
        description: "Database, runs, and artifacts.",
    },
    NavItem {
        name: "Monitoring",
        href: "/settings/monitoring",
        description: "CPU, memory, disk, concurrency.",
    },
];
pub const DIAGNOSTICS: &[NavItem] = &[NavItem {
    name: "Live Events",
    href: "/settings/live-events",
    description: "Real-time event stream.",
}];
pub const NAV_SECTIONS: &[NavSection] = &[
    NavSection {
        key: "general",
        label: "General",
        items: GENERAL,
    },
    NavSection {
        key: "workflows",
        label: "Workflows",
        items: WORKFLOWS,
    },
    NavSection {
        key: "administration",
        label: "Administration",
        items: ADMINISTRATION,
    },
    NavSection {
        key: "diagnostics",
        label: "",
        items: DIAGNOSTICS,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_navigation_cards_all_have_screens() {
        let cards = NAV_SECTIONS
            .iter()
            .flat_map(|section| section.items)
            .collect::<Vec<_>>();
        assert_eq!(cards.len(), 12);
        assert_eq!(cards[0].description, "LLM providers and credentials.");
        assert_eq!(cards[11].name, "Live Events");
        assert_eq!(NAV_SECTIONS[3].label, "");
        for card in cards {
            let section = card.section();
            if PROJECT_SETTINGS.contains(&section) {
                assert!(crate::pages::platform_screen(section).is_none());
                assert_eq!(
                    card.route("f1"),
                    format!("/dioxus/factories/f1/settings/{section}")
                );
            } else {
                assert!(
                    crate::pages::platform_screen(section).is_some(),
                    "{} has no screen",
                    card.href
                );
                assert_eq!(
                    card.route("f1"),
                    format!("/dioxus/factories/f1/settings/platform/{section}")
                );
            }
        }
    }
}
