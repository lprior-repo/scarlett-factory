use crate::routes::Route;
use crate::ui::Icon;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum NavSection {
    Workspace,
    Factory,
}

pub(crate) struct PaletteEntry {
    pub label: &'static str,
    pub to: fn(String) -> Route,
}

pub(crate) struct NavEntry {
    pub label: &'static str,
    pub icon: Icon,
    pub section: Option<NavSection>,
    pub to: fn(String) -> Route,
    pub selected: fn(&Route) -> bool,
    pub needs_knowledge: bool,
    pub palette: Option<PaletteEntry>,
}

const fn entry(
    label: &'static str,
    icon: Icon,
    section: Option<NavSection>,
    to: fn(String) -> Route,
    selected: fn(&Route) -> bool,
) -> NavEntry {
    NavEntry {
        label,
        icon,
        section,
        to,
        selected,
        needs_knowledge: false,
        palette: None,
    }
}

const fn palette(mut entry: NavEntry, label: &'static str, to: fn(String) -> Route) -> NavEntry {
    entry.palette = Some(PaletteEntry { label, to });
    entry
}

const fn knowledge_gated(mut entry: NavEntry) -> NavEntry {
    entry.needs_knowledge = true;
    entry
}

fn never(_: &Route) -> bool {
    false
}

pub(crate) static NAV: [NavEntry; 12] = [
    palette(
        entry(
            "Work",
            Icon::Work,
            None,
            |project_id| Route::Work {
                project_id,
                item: None,
            },
            never,
        ),
        "Go to Work",
        |project_id| Route::Work {
            project_id,
            item: None,
        },
    ),
    palette(
        entry(
            "Overview",
            Icon::Operations,
            None,
            |project_id| Route::Overview { project_id },
            never,
        ),
        "Go to Overview",
        |project_id| Route::Overview { project_id },
    ),
    palette(
        entry(
            "Needs Attention",
            Icon::Attention,
            Some(NavSection::Workspace),
            |project_id| Route::Attention { project_id },
            |route| matches!(route, Route::Attention { .. }),
        ),
        "Go to Attention",
        |project_id| Route::Attention { project_id },
    ),
    entry(
        "Operations",
        Icon::Operations,
        Some(NavSection::Workspace),
        |project_id| Route::Metrics { project_id },
        |route| matches!(route, Route::Metrics { .. } | Route::Overview { .. }),
    ),
    entry(
        "Audit",
        Icon::Audit,
        Some(NavSection::Workspace),
        |project_id| Route::Audit { project_id },
        |route| matches!(route, Route::Audit { .. }),
    ),
    entry(
        "Schedules",
        Icon::Calendar,
        Some(NavSection::Workspace),
        |project_id| Route::Schedules { project_id },
        |route| matches!(route, Route::Schedules { .. }),
    ),
    entry(
        "Fleet",
        Icon::Fleet,
        Some(NavSection::Workspace),
        |project_id| Route::Fleet { project_id },
        |route| matches!(route, Route::Fleet { .. }),
    ),
    palette(
        knowledge_gated(entry(
            "Knowledge",
            Icon::Book,
            Some(NavSection::Factory),
            |project_id| Route::Knowledge { project_id },
            |route| matches!(route, Route::Knowledge { .. }),
        )),
        "Go to Knowledge",
        |project_id| Route::Knowledge { project_id },
    ),
    entry(
        "Datasets",
        Icon::Data,
        Some(NavSection::Factory),
        |project_id| Route::Datasets {
            project_id,
            dataset_id: None,
        },
        |route| matches!(route, Route::Datasets { .. }),
    ),
    entry(
        "Workflows",
        Icon::Workflow,
        Some(NavSection::Factory),
        |_| Route::Workflows {},
        never,
    ),
    entry(
        "Stored agents",
        Icon::Agent,
        Some(NavSection::Factory),
        |_| Route::StoredAgents {},
        never,
    ),
    palette(
        entry(
            "Settings",
            Icon::Settings,
            Some(NavSection::Factory),
            |project_id| Route::Settings {
                project_id,
                section: "preferences".into(),
            },
            |route| matches!(route, Route::Settings { .. }),
        ),
        "Go to Settings",
        |project_id| Route::SettingsIndex { project_id },
    ),
];

pub(crate) fn section_entries(section: NavSection) -> impl Iterator<Item = &'static NavEntry> {
    NAV.iter()
        .filter(move |entry| entry.section == Some(section))
}

pub(crate) fn palette_entries() -> impl Iterator<Item = &'static PaletteEntry> {
    NAV.iter().filter_map(|entry| entry.palette.as_ref())
}

#[cfg(test)]
mod tests {
    use super::{NAV, palette_entries};
    use crate::routes::Route;
    use std::str::FromStr;

    fn assert_declared(label: &str, route: Route) {
        let url = route.to_string();
        let parsed =
            Route::from_str(&url).unwrap_or_else(|error| panic!("{label} ({url}): {error}"));
        assert!(
            !matches!(parsed, Route::NotFound { .. }),
            "{label} ({url}) points nowhere"
        );
        assert_eq!(parsed, route, "{label} ({url}) must round trip");
    }

    #[test]
    fn every_navigation_entry_resolves_to_a_declared_route() {
        assert!(!NAV.is_empty());
        for entry in &NAV {
            assert_declared(entry.label, (entry.to)("f1".to_string()));
        }
        for palette in palette_entries() {
            assert_declared(palette.label, (palette.to)("f1".to_string()));
        }
    }
}
