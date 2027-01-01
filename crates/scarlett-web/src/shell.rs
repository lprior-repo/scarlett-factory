use dioxus::prelude::*;

use crate::{
    api, card_metadata, command_palette, factory_switcher, feed,
    nav::{self, NavSection},
    routes::{Route, board_route, intake_route},
    sessions,
    ui::{Icon, NavItem},
};
use api::{BoardCatalog, Project};

pub(crate) fn App() -> Element {
    let features = use_resource(api::features);
    use_context_provider(|| features);
    use_context_provider(|| Signal::new(card_metadata::Drafts::default()));
    rsx! {
        document::Stylesheet { href: asset!("/assets/factory.css") }
        document::Stylesheet { href: asset!("/assets/view.css") }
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

    command_palette::use_shortcuts(is_open);

    rsx! {
        Outlet::<Route> {}
        command_palette::CommandPalette { is_open }
    }
}

pub(crate) type FactoryShellData = Resource<Result<(Project, BoardCatalog), api::ApiError>>;

#[component]
pub(crate) fn FactoryShell(project_id: String, active: String, child: Element) -> Element {
    let shell = use_resource(use_reactive!(|project_id| async move {
        futures::try_join!(api::project(&project_id), api::catalog(project_id.clone()))
    }));
    use_context_provider(|| shell);
    match &*shell.read() {
        Some(Ok((project, catalog))) if project.id == project_id => {
            if active.is_empty() {
                if let Some(board) = catalog.boards.first() {
                    return rsx! { Redirect { to: board_route(&project.id, &board.id, None) } };
                }
                if catalog.work_needs_repair() {
                    return rsx! { Redirect { to: Route::BoardSettings { project_id: project.id.clone(), board_id: "work".into(), phase_key: None } } };
                }
            }
            rsx! { FactoryFrame { key: "{project.id}", project_id: project.id.clone(), active, child } }
        }
        Some(Err(error)) => rsx! { ErrorNotice { message: error.to_string() } },
        Some(Ok(_)) | None => rsx! { p { role: "status", "Loading factory..." } },
    }
}

#[component]
fn FactoryFrame(project_id: String, active: String, child: Element) -> Element {
    let feed = feed::use_project_feed(&project_id);
    use_context_provider(|| feed);
    rsx! {
        div { class: "app-frame",
            Sidebar { active }
            {child}
        }
    }
}

#[component]
fn Sidebar(active: String) -> Element {
    let mut menu_open = use_signal(|| false);
    let Palette(mut palette) = use_context();
    let route = use_route::<Route>();
    let features = use_context::<Resource<Result<api::Features, api::ApiError>>>();
    let shell = use_context::<FactoryShellData>();
    let shell = shell.read();
    let Some(Ok((project, catalog))) = &*shell else {
        return rsx! {};
    };
    let knowledge_enabled = matches!(&*features.read(), Some(Ok(features)) if features.knowledge);
    rsx! {
        aside { class: "sidebar", "data-expanded": menu_open().to_string(),
            div { class: "brand-row",
                Link { to: Route::Home {}, class: "brand",
                    img { src: asset!("/assets/favicon.svg"), alt: "", width: "28", height: "28" }
                    "Scarlett"
                }
                button { class: "menu-toggle", aria_expanded: menu_open(), aria_controls: "factory-navigation",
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
                nav { aria_label: "Workspace", class: "workspace-nav",
                    if let Some(work) = catalog.boards.iter().find(|board| board.id == "work") {
                        NavItem { to: board_route(&project.id, &work.id, None), icon: Icon::Work, label: "Work",
                            active: active == "work" && matches!(route, Route::Work { .. } | Route::CustomBoard { .. }) }
                    }
                    for entry in nav::section_entries(NavSection::Workspace) {
                        NavItem {
                            key: "{entry.label}",
                            to: (entry.to)(project.id.clone()),
                            active: (entry.selected)(&route),
                            icon: entry.icon,
                            label: entry.label,
                        }
                    }
                }
                nav { aria_label: "Boards",
                    p { class: "nav-caption", "Boards" }
                    if catalog.work_needs_repair() {
                        NavItem { to: Route::BoardSettings { project_id: project.id.clone(), board_id: "work".into(), phase_key: None }, icon: Icon::Sliders, label: "Repair Work" }
                    }
                    for board in catalog.boards.iter().filter(|board| board.id != "work") {
                        NavItem { key: "{board.id}", to: board_route(&project.id, &board.id, None), class: "board-link",
                            active: board.id == active && matches!(route, Route::CustomBoard { .. }),
                            icon: Icon::Work, label: board.name.as_ref().unwrap_or(&board.title).clone() }
                    }
                    NavItem { to: Route::CreateBoard { project_id: project.id.clone() }, active: matches!(route, Route::CreateBoard { .. }), icon: Icon::Add, label: "New board" }
                }
                nav { aria_label: "Factory",
                    p { class: "nav-caption", "Factory" }
                    if !active.is_empty() {
                        NavItem { to: intake_route(&project.id, &active), active: matches!(route, Route::WorkIntake { .. } | Route::CustomIntake { .. }), icon: Icon::Routing, label: "Routing" }
                        NavItem { to: Route::BoardSettings { project_id: project.id.clone(), board_id: active.clone(), phase_key: None },
                            active: matches!(route, Route::BoardSettings { .. } | Route::WorkConfig { .. } | Route::WorkConfigPhase { .. } | Route::BoardConfig { .. } | Route::BoardConfigPhase { .. }),
                            icon: Icon::Sliders, label: "Board settings" }
                    }
                    for entry in nav::section_entries(NavSection::Factory).filter(|entry| knowledge_enabled || !entry.needs_knowledge) {
                        NavItem {
                            key: "factory-{entry.label}",
                            to: (entry.to)(project.id.clone()),
                            active: (entry.selected)(&route),
                            icon: entry.icon,
                            label: entry.label,
                        }
                    }
                }
                details { class: "recent-sessions",
                    summary { {Icon::Sessions.draw()} "Sessions" }
                    sessions::SessionSidebar { project_id: project.id.clone() }
                }
            }
        }
    }
}

#[component]
pub(crate) fn ErrorNotice(message: String) -> Element {
    rsx! { p { class: "error", role: "alert", "{message}" } }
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
