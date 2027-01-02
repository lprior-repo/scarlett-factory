use dioxus::html::input_data::keyboard_types::Key;
use dioxus::prelude::*;

use crate::{
    api, card_metadata, command_palette, factory_switcher, features, feed, nav, screens,
    routes::{Route, board_route, intake_route},
    sessions,
    ui::{self, Icon, NavItem},
};
use api::{BoardCatalog, Project};

pub(crate) fn App() -> Element {
    features::provide();
    use_context_provider(|| Signal::new(card_metadata::Drafts::default()));
    let install_css = crate::screens::installation::ui::INSTALL_CSS;
    use_context_provider(|| screens::SelectedProject(Signal::new(None)));
    use_context_provider(screens::RunScreens::production);
    rsx! {
        document::Stylesheet { href: asset!("/assets/factory.css") }
        document::Stylesheet { href: asset!("/assets/insights.css") }
        document::Stylesheet { href: asset!("/assets/view.css") }
        document::Stylesheet { href: asset!("/assets/ui.css") }
        document::Style { "{install_css}" }
        document::Link { rel: "icon", href: asset!("/assets/favicon.svg"), r#type: "image/svg+xml" }
        Router::<Route> {}
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Palette(pub(crate) Signal<bool>);

#[component]
pub(crate) fn AppShell() -> Element {
    let is_open = use_signal(|| false);
    use_context_provider(|| Palette(is_open));
    let shell_data = use_signal(|| None::<FactoryShellData>);
    use_context_provider(|| shell_data);

    command_palette::use_shortcuts(is_open);

    rsx! {
        Outlet::<Route> {}
        features::LoadFailure {}
        command_palette::CommandPalette { is_open }
    }
}

pub(crate) type FactoryShellData = Resource<Result<(Project, BoardCatalog), api::ApiError>>;
pub(crate) type ShellCatalog = Signal<Option<FactoryShellData>>;

pub(crate) fn catalog_for_project<'a>(
    snapshot: &'a Option<Result<(Project, BoardCatalog), api::ApiError>>,
    project_id: &str,
) -> Option<&'a (Project, BoardCatalog)> {
    match snapshot {
        Some(Ok(data)) if data.0.id == project_id => Some(data),
        _ => None,
    }
}

#[component]
pub(crate) fn FactoryShell(
    project_id: String,
    active: String,
    #[props(default = true)] board_context: bool,
    child: Element,
) -> Element {
    let shell = use_resource(use_reactive!(|project_id| async move {
        futures::try_join!(api::project(&project_id), api::catalog(project_id.clone()))
    }));
    let selected_project = use_context::<screens::SelectedProject>();
    let reactive_project = project_id.clone();
    use_effect(use_reactive!(|reactive_project| {
        selected_project.choose(Some(reactive_project.clone()));
    }));
    use_context_provider(|| shell);
    let mut shell_data = use_context::<ShellCatalog>();
    use_effect(use_reactive!(|project_id| {
        let snapshot = shell.read();
        shell_data.set(catalog_for_project(&snapshot, &project_id).map(|_| shell));
    }));
    let mut shell_data_drop = shell_data;
    use_drop(move || shell_data_drop.set(None));
    match &*shell.read() {
        Some(Ok((project, catalog))) if project.id == project_id => {
            if board_context && active.is_empty() {
                if let Some(board) = catalog.boards.first() {
                    return rsx! { Redirect { to: board_route(&project.id, &board.id, None) } };
                }
                if catalog.work_needs_repair() {
                    return rsx! { Redirect { to: Route::BoardSettings { project_id: project.id.clone(), board_id: "work".into(), phase_key: None } } };
                }
            }
            rsx! { FactoryFrame { key: "{project.id}", project_id: project.id.clone(), active, board_context, child } }
        }
        Some(Err(error)) => rsx! { { ui::problem_notice(error) } },
        Some(Ok(_)) | None => rsx! { p { role: "status", "Loading factory..." } },
    }
}

#[component]
fn FactoryFrame(
    project_id: String,
    active: String,
    board_context: bool,
    child: Element,
) -> Element {
    let feed = feed::use_project_feed(&project_id);
    use_context_provider(|| feed);
    rsx! {
        div { class: "app-frame",
            a { class: "factory-skip", href: "#factory-content",
                onclick: move |event| {
                    event.prevent_default();
                    focus_element("factory-content");
                },
                "Skip to content"
            }
            Sidebar { active, board_context }
            div { id: "factory-content", tabindex: "-1",
                crate::budget_center::OwnerAlerts { project: project_id.clone() }
                {child}
            }
        }
    }
}

fn focus_element(id: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        if let Some(target) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id(id))
            .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = target.focus();
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = id;
}

#[component]
fn Sidebar(active: String, board_context: bool) -> Element {
    let mut menu_open = use_signal(|| false);
    let Palette(mut palette) = use_context();
    let route = use_route::<Route>();
    let location = use_router().full_route_string();
    use_effect(use_reactive!(|location| {
        let _ = &location;
        menu_open.set(false);
    }));
    let shell = use_context::<FactoryShellData>();
    let shell = shell.read();
    let Some(Ok((project, catalog))) = &*shell else {
        return rsx! {};
    };
    let work_board = catalog.boards.iter().any(|board| board.id == "work");
    rsx! {
        aside { class: "sidebar", aria_label: "Factory navigation", "data-expanded": menu_open().to_string(),
            onkeydown: move |event| {
                if event.key() == Key::Escape && menu_open() {
                    event.prevent_default();
                    focus_element("factory-menu-toggle");
                    menu_open.set(false);
                }
            },
            div { class: "brand-row",
                Link { to: Route::Home {}, class: "brand",
                    img { src: asset!("/assets/favicon.svg"), alt: "", width: "28", height: "28" }
                    "Scarlett"
                }
                button { id: "factory-menu-toggle", class: "menu-toggle", r#type: "button",
                    aria_expanded: menu_open(), aria_controls: "factory-navigation",
                    onclick: move |_| menu_open.toggle(),
                    {Icon::Menu.draw()}
                    "Menu"
                }
            }
            div { id: "factory-navigation",
                factory_switcher::FactorySwitcher { project_id: project.id.clone(), project_name: project.name.clone() }
                button { class: "command-launcher", onclick: move |_| palette.set(true),
                    {Icon::Search.draw()} "Commands" kbd { "Ctrl K" }
                }
                NavGroup { group: nav::Group::Work, project_id: project.id.clone(), work_board }
                nav { aria_label: "Boards",
                    p { class: "nav-caption", "Boards" }
                    if catalog.work_needs_repair() {
                        NavItem { to: Route::BoardSettings { project_id: project.id.clone(), board_id: "work".into(), phase_key: None }.to_string(), icon: Icon::Sliders, label: "Repair Work" }
                    }
                    for board in catalog.boards.iter().filter(|board| board.id != "work") {
                        NavItem { key: "{board.id}", to: board_route(&project.id, &board.id, None).to_string(), class: "board-link",
                            active: board.id == active && matches!(route, Route::CustomBoard { .. }),
                            icon: Icon::Work, label: board.name.as_ref().unwrap_or(&board.title).clone() }
                    }
                    NavItem { to: Route::CreateBoard { project_id: project.id.clone() }.to_string(), active: matches!(route, Route::CreateBoard { .. }), icon: Icon::Add, label: "New board" }
                }
                if board_context && catalog.boards.iter().any(|board| board.id == active) {
                    BoardNavigation { project_id: project.id.clone(), board_id: active, route }
                }
                for group in nav::Group::ALL.into_iter().filter(|group| *group != nav::Group::Work) {
                    NavGroup { key: "{group.label()}", group, project_id: project.id.clone(), work_board }
                }
                details { class: "recent-sessions",
                    summary { {Icon::Sessions.draw()} "Sessions" }
                    nav { aria_label: "Session actions",
                        NavItem { to: Route::NewSession { project_id: project.id.clone() }.to_string(), icon: Icon::Add, label: "New session" }
                    }
                    sessions::SessionSidebar { project_id: project.id.clone() }
                }
            }
        }
    }
}

#[component]
fn BoardNavigation(project_id: String, board_id: String, route: Route) -> Element {
    rsx! {
        nav { aria_label: "Board configuration",
            p { class: "nav-caption", "Board configuration" }
            NavItem { to: intake_route(&project_id, &board_id).to_string(),
                active: matches!(route, Route::WorkIntake { .. } | Route::CustomIntake { .. }),
                icon: Icon::Routing, label: "Routing" }
            NavItem { to: Route::BoardSettings { project_id: project_id.clone(), board_id: board_id.clone(), phase_key: None }.to_string(),
                active: matches!(route, Route::BoardSettings { .. }),
                icon: Icon::Sliders, label: "Board settings" }
            NavItem { to: crate::routes::config_route(project_id, &board_id, None).to_string(),
                active: matches!(route, Route::WorkConfig { .. } | Route::WorkConfigPhase { .. }
                    | Route::BoardConfig { .. } | Route::BoardConfigPhase { .. }),
                icon: Icon::Workflow, label: "Board phases" }
        }
    }
}

#[component]
fn NavGroup(group: nav::Group, project_id: String, work_board: bool) -> Element {
    let route = use_route::<Route>();
    let flags = features::use_flags();
    let entries: Vec<_> = nav::group_entries(group)
        .filter(|entry| entry.gate.allows(work_board, &flags.read()))
        .collect();
    if entries.is_empty() {
        return rsx! {};
    }
    rsx! {
        nav { aria_label: group.label(),
            if group != nav::Group::Work {
                p { class: "nav-caption", "{group.label()}" }
            }
            for entry in entries {
                if let Some(icon) = entry.sidebar {
                    NavItem {
                        key: "{entry.label}",
                        to: nav::path(entry.to, entry.project_query, &project_id),
                        active: (entry.selected)(&route),
                        icon,
                        label: entry.label,
                    }
                }
            }
        }
    }
}

#[component]
pub(crate) fn ErrorNotice(message: String) -> Element {
    rsx! { p { class: "error", role: "alert", "{message}" } }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(
        id: &str,
    ) -> Result<Option<Result<(Project, BoardCatalog), api::ApiError>>, serde_json::Error> {
        let project: Project = serde_json::from_str(&format!(r#"{{"id":"{id}","name":"{id}"}}"#))?;
        let catalog: BoardCatalog = serde_json::from_str(r#"{"boards":[]}"#)?;
        Ok(Some(Ok((project, catalog))))
    }

    fn published_project<'a>(
        snapshot: &'a Option<Result<(Project, BoardCatalog), api::ApiError>>,
        current: &str,
    ) -> Option<&'a str> {
        catalog_for_project(snapshot, current).map(|(project, _)| project.id.as_str())
    }

    #[test]
    fn switching_to_a_loading_project_publishes_no_catalog() -> Result<(), serde_json::Error> {
        let loaded_a = snapshot("a")?;
        assert_eq!(published_project(&loaded_a, "a"), Some("a"));
        assert_eq!(published_project(&None, "b"), None);
        assert_eq!(published_project(&loaded_a, "b"), None);
        Ok(())
    }

    #[test]
    fn a_late_response_from_the_previous_project_is_not_published() -> Result<(), serde_json::Error>
    {
        let late_a = snapshot("a")?;
        assert_eq!(published_project(&late_a, "b"), None);
        let loaded_b = snapshot("b")?;
        assert_eq!(published_project(&loaded_b, "b"), Some("b"));
        Ok(())
    }

    #[test]
    fn a_failed_catalog_is_not_published() {
        let failed = Some(Err(api::ApiError::Http {
            status: 503,
            message: None,
        }));
        assert_eq!(published_project(&failed, "a"), None);
    }
}

#[component]
pub(crate) fn Redirect(to: Route) -> Element {
    let navigator = use_navigator();
    use_effect(use_reactive!(|to| {
        if let Some(external) = navigator.replace(to) {
            tracing::warn!(?external, "Expected local route");
        }
    }));
    rsx! { p { role: "status", "Opening Scarlett…" } }
}
